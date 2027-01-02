//! Transcript persistence for broker-native interactive agent turns.
//!
//! Writes directly to `<profile>/state/threads.db` and `<profile>/state/sessions.json`
//! while the broker holds `ProfileLock`. Returns full shared `ThreadEntry` objects
//! matching `src/shared/thread.ts` with no GPUI wire projection.

pub mod edits;
mod handoff;
mod helpers;
mod memory;
pub use memory::{open_memory, review_memory};

#[cfg(test)]
mod tests;

use super::*;
use crate::desktop::runtime::{Event, Outcome};
use crate::desktop::usage::{TurnModelUsageState, UsageRecord};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use helpers::{
    SessionUsageState, build_turn_usage, check_turn_state, derive_fallback_title,
    extract_control_values, id_number, infer_tool_kind, is_valid_interrupted,
    normalize_permission_options, normalize_tool_status, parse_existing_usage, sanitize_id,
    sanitize_short_text, settle_entry_in_place, sync_config_controls, truncate_utf8,
    validate_settings_agent_enabled, validate_stored_session,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Component;

const MAX_PROMPT_UNITS: usize = 256 * 1024;
const IMAGE_BYTES: u64 = 15 * 1024 * 1024 / 4;
const ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const MAX_ENTRY_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOOL_TITLE_BYTES: usize = 200;
const MAX_DETAIL_BYTES: usize = 64 * 1024;
const FLUSH_INTERVAL_MS: u64 = 250;
const FLUSH_BYTES_THRESHOLD: usize = 16 * 1024;
const FLUSH_ENTRY_THRESHOLD: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnPhase {
    Ready,
    Running,
    Finished,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Regular,
    Cli,
    Prompt,
    Retry,
}

struct TrackedEntry {
    pos: i64,
    entry: Value,
}

struct TrackedThought {
    pos: i64,
    started_at: u64,
    entry: Value,
}

struct TrackedPermission {
    pos: i64,
    options: Vec<Value>,
    answered: bool,
    entry: Value,
}

#[derive(Clone, Copy)]
pub enum JobOrigin<'a> {
    Routine(&'a Value),
    Task(&'a Value),
    Bot(&'a Value),
}

impl<'a> JobOrigin<'a> {
    pub(super) fn fields(self) -> (&'static str, &'static str, &'a Value) {
        match self {
            Self::Routine(r) => ("routine", "routine", r),
            Self::Task(t) => ("task", "task", t),
            Self::Bot(b) => ("bot_work", "bot", b),
        }
    }

    pub(super) fn validate(self) -> ResultOf<()> {
        let id = |v: &Value| v.as_str().and_then(parse_entry_id).is_some();
        let valid = match self {
            Self::Routine(r) => id(&r["routineId"]),
            Self::Task(t) => parse_task_ref_id(Some(t)).is_some(),
            Self::Bot(b) => {
                b["role"] == "work"
                    && id(&b["requestId"])
                    && b["botId"]
                        .as_str()
                        .and_then(|s| s.strip_prefix("bot-"))
                        .is_some_and(|s| {
                            (6..=24).contains(&s.len())
                                && s.bytes()
                                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                        })
            }
        };
        valid.then_some(()).ok_or(INVALID)
    }
}

/// A single broker-owned turn. Interactive callers cannot open a job as a user session.
pub struct Writer {
    pub agent: String,
    pub cwd: PathBuf,
    pub resume: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,

    profile: PathBuf,
    project: String,
    session_id: String,
    conn: Option<Connection>,
    has_json_zstd: bool,
    acp_session_id: String,
    handoff_from: Option<String>,
    takeover: Option<Value>,
    stored_session: Value,
    next_pos: i64,
    thread_updated_at: i64,
    next_entry_num: u64,
    existing_ids: HashSet<String>,
    stale_open_entries: Vec<TrackedEntry>,
    has_title: bool,
    has_custom_title: bool,
    derived_title: Option<String>,
    had_interrupted: bool,

    phase: TurnPhase,
    turn_started_at: u64,
    last_agent_entry_id: Option<String>,
    open_agent: Option<TrackedEntry>,
    open_thought: Option<TrackedThought>,
    tools: HashMap<String, TrackedEntry>,
    permissions: HashMap<String, TrackedPermission>,
    dirty_entries: BTreeMap<i64, Value>,
    pending_blobs: Vec<PendingBlob>,
    queued_media: Vec<crate::desktop::runtime::attachments::Attachments>,
    dirty_header: bool,
    last_flush_at: u64,
    dirty_bytes: usize,
    session_usage: Option<SessionUsageState>,
    turn_usage_models: BTreeMap<String, TurnModelUsageState>,
    usage_entry: Option<String>,
    waiting_for_user: bool,
    pending_options: HashMap<String, String>,
    user_entry: Option<TrackedEntry>,
    queued_entry: Option<String>,
    pub previous_turn: Option<String>,
    rewinding: bool,
    retrying: bool,
    limit_turn: Option<Value>,
}

impl Writer {
    /// Preflights an existing local desktop user session without mutating disk.
    pub fn open(profile: &Path, session: &str) -> Result<Writer, &'static str> {
        Self::open_scoped(profile, session, None, None, Start::Regular)
    }

    pub fn open_cli(profile: &Path, session: &str) -> ResultOf<Self> {
        Self::open_scoped(profile, session, None, None, Start::Cli)
    }

    pub fn open_prompt(profile: &Path, session: &str) -> ResultOf<Self> {
        Self::open_scoped(profile, session, None, None, Start::Prompt)
    }

    pub fn open_queued(profile: &Path, session: &str, entry: &str) -> ResultOf<Self> {
        Self::open_scoped(profile, session, None, Some(entry), Start::Regular)
    }

    pub fn open_job(
        profile: &Path,
        session: &str,
        job: JobOrigin<'_>,
    ) -> Result<Writer, &'static str> {
        job.validate()?;
        Self::open_scoped(profile, session, Some(job), None, Start::Regular)
    }

    fn open_scoped(
        profile: &Path,
        session: &str,
        job: Option<JobOrigin<'_>>,
        queued: Option<&str>,
        start: Start,
    ) -> ResultOf<Self> {
        let session_id = parse_entry_id(session).ok_or(INVALID)?;
        if !validate_profile_root(profile)? {
            return Err("not_found");
        }
        check_host_pending_state(profile)?;
        if has_folder_question(profile, session_id)? {
            return Err("session_busy");
        }

        let settings = read_safe_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)?;
        let store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let projects_store = Index::projects(profile)?;
        let owners = parse_projects_file(&projects_store.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;

        let &record = directory.records.get(session_id).ok_or("not_found")?;
        let row = store.value["sessions"]
            .as_array()
            .ok_or("invalid_session_index")?
            .iter()
            .find(|r| r["id"] == session_id)
            .ok_or("not_found")?;

        let authorized = if let Some(job) = job {
            let (origin, key, reference) = job.fields();
            row["origin"] == origin && row.get(key) == Some(reference)
        } else {
            record.origin == SessionOrigin::User && is_listed_session(record, &directory.records)
        };
        if !authorized
            || !linkable_session(record)
            || record.archived_at.is_some()
            || is_archived_session(record, &directory.records)
            || row.get("prepared") == Some(&Value::Bool(true))
            || record.has_side
            || row.get("side").is_some_and(|v| !v.is_null())
        {
            return Err(RESTRICTED);
        }

        let is_scratch =
            directory
                .scratch
                .is_scratch_record(record, &directory.records, HOST_IS_WINDOWS);
        if !is_scratch
            && let Some(owner) = projects::owning_project(record, &owners.projects)
            && owner.archived_at.is_some()
        {
            return Err(RESTRICTED);
        }

        if crate::desktop::agents::catalog::is_retired_harness(&record.agent_id) {
            return Err("agent_unavailable");
        }
        validate_settings_agent_enabled(settings.as_ref(), &record.agent_id)?;

        // An empty allow-list is harmless. Never drop a nonempty grant or
        // substitute a local identity for a remote-initiated session.
        let starter_matches = match start {
            Start::Cli => row["startedBy"] == "external:cli",
            _ => row["startedBy"].is_null(),
        };
        if !row["remoteStartedBy"].is_null() || !starter_matches {
            return Err(RESTRICTED);
        }
        for key in ["authorizedRoots", "allowedPaths"] {
            if !row[key].is_null() && !row[key].as_array().is_some_and(Vec::is_empty) {
                return Err("workspace_scope_required");
            }
        }
        for key in ["carry", "promptPrefix", "promptPrefixSnapshot"] {
            if !row[key].is_null() && row[key] != "" {
                return Err("session_context_required");
            }
        }
        if (!row["waitingDecisions"].is_null()
            && !row["waitingDecisions"]
                .as_array()
                .is_some_and(Vec::is_empty))
            || row["heldOutside"] == true
            || !row["stillRunning"].is_null()
            || row["waitingBackground"] == true
        {
            return Err("session_busy");
        }
        if row
            .get("importInfo")
            .and_then(Value::as_object)
            .and_then(|i| i.get("tier"))
            .and_then(Value::as_str)
            == Some("replica")
        {
            return Err(RESTRICTED);
        }
        for busy_key in ["queue", "pendingInterSession"] {
            if busy_key == "queue"
                && let Some(entry) = queued
            {
                if !row["queue"]
                    .as_array()
                    .is_some_and(|q| q.iter().any(|v| v["id"] == entry && v["approval"] != true))
                {
                    return Err("not_found");
                }
                continue;
            }
            if let Some(val) = row.get(busy_key)
                && !val.is_null()
            {
                let arr = val.as_array().ok_or("invalid_queue")?;
                if !arr.is_empty() && !(busy_key == "queue" && start == Start::Retry) {
                    return Err("session_busy");
                }
            }
        }
        if record
            .worktree
            .as_ref()
            .is_some_and(|wt| wt.removed.as_deref() == Some("branch"))
        {
            return Err("project_unavailable");
        }

        let had_interrupted = match row.get("interrupted") {
            None | Some(Value::Null) => false,
            Some(val) => {
                if !is_valid_interrupted(val) {
                    return Err("invalid_interruption");
                }
                true
            }
        };

        let raw_acp = row
            .get("acpSessionId")
            .and_then(Value::as_str)
            .ok_or("invalid_session_id")?;
        if !raw_acp.is_empty()
            && (has_control_char(raw_acp) || utf16_len(raw_acp) > MAX_ENTRY_ID_UTF16)
        {
            return Err("invalid_session_id");
        }

        let cwd_str = match &record.worktree {
            Some(wt) => wt.cwd.as_deref().unwrap_or(wt.path.as_str()),
            None => record.project_path.as_str(),
        };
        let cwd = PathBuf::from(cwd_str);
        if cwd_str.is_empty()
            || cwd_str.contains('\0')
            || !cwd.is_absolute()
            || cwd.components().any(|c| matches!(c, Component::ParentDir))
        {
            return Err("project_unavailable");
        }
        if !is_existing_dir(cwd_str) {
            return Err("project_unavailable");
        }

        let rewinding = !row["rewound"].is_null();
        let mut previous_turn =
            if !rewinding && record.agent_id == "pi" && !row["branchLeafId"].is_null() {
                Some(
                    row["branchLeafId"]
                        .as_str()
                        .and_then(sanitize_id)
                        .ok_or(INVALID)?
                        .to_owned(),
                )
            } else {
                None
            };
        if rewinding {
            if matches!(start, Start::Regular | Start::Cli)
                || row["rewound"]["native"] != true
                || row["rewound"]["turns"].as_u64().is_none_or(|t| t == 0)
            {
                return Err(RESTRICTED);
            }
            if row["rewound"]["point"]["isFirst"] != true {
                if harness_of(&record.agent_id) != "codex" || raw_acp.is_empty() {
                    return Err(RESTRICTED);
                }
                previous_turn = Some(
                    row["rewound"]["point"]["previousForkPoint"]["ref"]
                        .as_str()
                        .and_then(sanitize_id)
                        .ok_or(RESTRICTED)?
                        .to_owned(),
                );
            }
        }
        let conn = db::open_threads_read(profile)?;
        let mut stored_session: Value =
            serde_json::from_str(db::EMPTY_STORED_SESSION_JSON).map_err(|_| FAILED)?;
        if let Some(title) = record.title.as_deref() {
            stored_session["title"] = json!(title);
        }
        let mut next_pos: i64 = 0;
        let mut thread_updated_at: i64 = 0;
        let mut next_entry_num: u64 = 0;
        let mut existing_ids = HashSet::new();
        let mut stale_open_entries = Vec::new();
        let mut last_agent_entry_id = None;

        if let Some(ref db_conn) = conn {
            let has_set_aside = db::table_exists(db_conn, "set_aside")?;
            if rewinding && !has_set_aside {
                return Err("conflict");
            }
            let mut last_aside = -1;
            if has_set_aside {
                let mut stmt = db_conn
                    .prepare("SELECT pos, entry_id FROM set_aside WHERE session_id=?1 ORDER BY pos")
                    .map_err(|_| FAILED)?;
                let mut rows = stmt.query([session_id]).map_err(|_| FAILED)?;
                while let Some(set_aside) = rows.next().map_err(|_| FAILED)? {
                    let pos: i64 = set_aside.get(0).map_err(|_| FAILED)?;
                    let id: String = set_aside.get(1).map_err(|_| FAILED)?;
                    if !rewinding
                        || pos <= last_aside
                        || parse_entry_id(&id).is_none()
                        || (last_aside < 0 && row["rewound"]["entryId"] != id)
                        || existing_ids.len() >= 1_000_000
                    {
                        return Err("conflict");
                    }
                    // A failed upstream fork can still be put back. Keep the
                    // original suffix's entry ids reserved until it succeeds.
                    last_aside = pos;
                    next_entry_num = next_entry_num.max(id_number(&id));
                    if !existing_ids.insert(id) {
                        return Err("conflict");
                    }
                }
                if rewinding && last_aside < 0 {
                    return Err("conflict");
                }
            }
            let head = db::visit_thread(db_conn, session_id, |item, next_pos| {
                if item.pos < 0 || item.pos >= next_pos {
                    return Err("invalid_entry");
                }
                if parse_entry_id(&item.entry_id).is_none() {
                    return Err("invalid_entry");
                }
                if item.value.get("id").and_then(Value::as_str) != Some(item.entry_id.as_str())
                    || item.value.get("kind").and_then(Value::as_str) != Some(item.kind.as_str())
                {
                    return Err("invalid_entry");
                }
                next_entry_num = next_entry_num.max(id_number(&item.entry_id));
                if !existing_ids.insert(item.entry_id.clone()) {
                    return Err("conflict");
                }
                if matches!(item.kind.as_str(), "agent" | "thought" | "tool") {
                    last_agent_entry_id = Some(item.entry_id.clone());
                }
                let mut settled = item.value;
                if settle_entry_in_place(&mut settled, None, "withdrawn") {
                    stale_open_entries.push(TrackedEntry {
                        pos: item.pos,
                        entry: settled,
                    });
                }
                Ok(())
            })?;
            if let Some(stored) = head {
                if stored.agent_id != record.agent_id
                    || stored.acp_session_id != raw_acp
                    || stored.next_pos <= last_aside
                    || stored.updated_at < 0
                {
                    return Err("conflict");
                }
                validate_stored_session(&stored.session_json)?;
                check_turn_state(&stored.session_json)?;
                stored_session = stored.session_json;
                next_pos = stored.next_pos;
                thread_updated_at = stored.updated_at;
            } else {
                if !raw_acp.is_empty() || rewinding {
                    return Err("thread_missing");
                }
                let orphan: Option<i64> = db_conn
                    .query_row(
                        "SELECT 1 FROM entries WHERE session_id = ?1 LIMIT 1",
                        [session_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|_| FAILED)?;
                if orphan.is_some() {
                    return Err("invalid_entry");
                }
            }
        } else if !raw_acp.is_empty() || rewinding {
            return Err("thread_missing");
        }

        let (model, mode, effort) = extract_control_values(&stored_session, row);
        let model = if let Some(provider) = row.get("provider").filter(|v| !v.is_null()) {
            let harness = crate::desktop::agents::catalog::harness_of(&record.agent_id);
            if harness == "codex"
                && !provider["protocol"].is_null()
                && provider["protocol"] != "responses"
            {
                return Err("unsupported_provider_protocol");
            }
            Some(crate::desktop::providers::encode(provider)?)
        } else {
            model
        };
        let session_usage = parse_existing_usage(stored_session.get("usage"));

        Ok(Writer {
            agent: record.agent_id.clone(),
            cwd,
            resume: (!raw_acp.is_empty() && (!rewinding || previous_turn.is_some()))
                .then(|| raw_acp.to_owned()),
            previous_turn,
            rewinding,
            retrying: start == Start::Retry,
            limit_turn: None,
            model,
            mode,
            effort,
            profile: profile.to_path_buf(),
            project: record.project_path.clone(),
            session_id: session_id.to_owned(),
            conn: None,
            has_json_zstd: false,
            acp_session_id: raw_acp.to_owned(),
            handoff_from: None,
            takeover: None,
            stored_session,
            next_pos,
            thread_updated_at,
            next_entry_num,
            existing_ids,
            stale_open_entries,
            has_title: record
                .title
                .as_deref()
                .is_some_and(|t| !title_without_ahead(t).trim().is_empty()),
            has_custom_title: record.custom_title.is_some(),
            derived_title: None,
            had_interrupted,
            phase: TurnPhase::Ready,
            turn_started_at: 0,
            last_agent_entry_id,
            open_agent: None,
            open_thought: None,
            tools: HashMap::new(),
            permissions: HashMap::new(),
            dirty_entries: BTreeMap::new(),
            pending_blobs: Vec::new(),
            queued_media: Vec::new(),
            dirty_header: false,
            last_flush_at: 0,
            dirty_bytes: 0,
            session_usage,
            turn_usage_models: BTreeMap::new(),
            usage_entry: None,
            waiting_for_user: false,
            pending_options: HashMap::new(),
            user_entry: None,
            queued_entry: queued.map(str::to_owned),
        })
    }

    /// Exclusive end of the settled transcript before the first live event.
    pub fn next_position(&self) -> i64 {
        self.next_pos
    }

    /// The title committed by this prompt, if the session did not already have one.
    pub fn derived_title(&self) -> Option<&str> {
        self.derived_title.as_deref()
    }

    /// Persists the user prompt immediately so cancellation or send failures never lose it.
    pub fn start(&mut self, text: &str, now: u64) -> Result<Vec<Value>, &'static str> {
        self.start_with_content(text, now, user_content(&json!({ "text": text }))?)
    }

    /// Persists a user prompt built from original serialized GPUI `Submission` fields.
    pub fn start_with_content(
        &mut self,
        text: &str,
        now: u64,
        content: TurnContent,
    ) -> Result<Vec<Value>, &'static str> {
        if self.phase != TurnPhase::Ready {
            return Err("conflict");
        }
        if now > MAX_SAFE_INT || content.text != text {
            return Err(INVALID);
        }
        let TurnContent {
            items,
            blobs,
            queued_media,
            ..
        } = content;
        self.queued_media = queued_media;

        if self.conn.is_none() {
            crate::desktop::threads::create_if_missing(&self.profile)?;
            let conn = db::open_threads_write(&self.profile)
                .map_err(|_| FAILED)?
                .ok_or(FAILED)?;
            let current: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT next_pos, updated_at FROM threads WHERE session_id=?1",
                    [&self.session_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|_| FAILED)?;
            if current.unwrap_or_default() != (self.next_pos, self.thread_updated_at) {
                return Err("conflict");
            }
            if !blobs.is_empty() && !db::table_exists(&conn, "blobs").map_err(|_| FAILED)? {
                return Err("attachment_store_unavailable");
            }
            self.has_json_zstd = db::entries_has_json_zstd(&conn).map_err(|_| FAILED)?;
            self.conn = Some(conn);
        }

        let mut changed = Vec::new();
        for settled in std::mem::take(&mut self.stale_open_entries) {
            self.stage_entry(settled.pos, settled.entry.clone());
            changed.push(settled.entry);
        }

        if !self.has_title
            && !self.has_custom_title
            && let Some(title) = derive_fallback_title(text, &self.agent)
        {
            self.stored_session["title"] = json!(&title);
            self.derived_title = Some(title);
            self.has_title = true;
            self.dirty_header = true;
        }

        if sync_config_controls(
            &mut self.stored_session,
            self.model.as_deref(),
            self.mode.as_deref(),
            self.effort.as_deref(),
        ) {
            self.dirty_header = true;
        }

        if let Some(takeover) = self.takeover.take() {
            let pos = self.alloc_pos();
            self.stage_entry(pos, takeover.clone());
            changed.push(takeover);
        }
        if self.user_entry.is_none() {
            let id = self.alloc_entry_id();
            let pos = self.alloc_pos();
            let mut user = json!({"kind":"user","id":id,"content":items});
            if now > 0 {
                user["at"] = json!(now);
            }
            if self.retrying || (self.limit_turn.is_some() && self.queued_entry.is_none()) {
                user["from"] =
                    json!({"sessionId":"","title":"","report":false,"event":{"kind":"retried"}});
            }
            self.stage_entry(pos, user.clone());
            self.user_entry = Some(TrackedEntry {
                pos,
                entry: user.clone(),
            });
            changed.push(user);
        }
        self.pending_blobs = blobs;
        self.dirty_header = true;

        self.flush_db(now)
            .inspect_err(|_| self.pending_blobs.clear())?;
        self.save_session_index(now, IndexUpdate::TurnStart)?;

        self.phase = TurnPhase::Running;
        self.turn_started_at = now;
        self.last_flush_at = now;
        self.had_interrupted = false;
        Ok(changed)
    }

    /// Keep a plan update in the same sequence as the streaming agent entries.
    pub fn set_plan(&mut self, items: &[Value], now: u64) -> ResultOf<Value> {
        if self.phase != TurnPhase::Running
            || now > MAX_SAFE_INT
            || !(1..=20).contains(&items.len())
        {
            return Err(INVALID);
        }
        let mut active = false;
        for item in items {
            if item.as_object().is_none_or(|m| m.len() != 2)
                || item["content"].as_str().is_none_or(|s| {
                    s.trim().is_empty() || s.chars().count() > 60 || s.chars().any(char::is_control)
                })
            {
                return Err(INVALID);
            }
            match item["status"].as_str() {
                Some("pending" | "completed") => {}
                Some("in_progress") if !active => active = true,
                _ => return Err(INVALID),
            }
        }
        let entry =
            json!({"kind":"plan", "id":self.alloc_entry_id(), "updatedAt":now, "items":items});
        let pos = self.alloc_pos();
        self.stage_entry(pos, entry.clone());
        self.flush_db(now)?;
        crate::desktop::history::live::task_plan(&entry)
    }

    /// Keep task summaries with the turn. Process handles and output stay in the broker.
    pub fn background_tasks(&mut self, mut live: Vec<Value>) {
        if live.is_empty() {
            return;
        }
        if let Some(old) = self.stored_session["background"].as_array() {
            let ids = live
                .iter()
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect::<std::collections::HashSet<_>>();
            live.extend(
                old.iter()
                    .filter(|v| v["id"].as_str().is_some_and(|id| !ids.contains(id)))
                    .cloned(),
            );
        }
        live.truncate(crate::desktop::board::MAX_TASKS);
        self.stored_session["background"] = Value::Array(live);
        self.dirty_header = true;
    }

    /// Applies one runtime event, coalescing streaming deltas and flushing at checkpoints.
    pub fn apply(&mut self, event: &Event, now: u64) -> Result<Vec<Value>, &'static str> {
        if self.phase != TurnPhase::Running {
            return Err("conflict");
        }
        if now > MAX_SAFE_INT {
            return Err(INVALID);
        }

        match event {
            Event::BoardUpdate(_) => Ok(Vec::new()),
            Event::SteerResult(_) => Err(INVALID),
            Event::FileChanges { id, items } => {
                let Some(tool) = self.tools.get_mut(id) else {
                    return Err("invalid_entry");
                };
                tool.entry["content"] = json!(items);
                tool.entry["toolKind"] = json!("edit");
                let (pos, entry) = (tool.pos, tool.entry.clone());
                self.stage_entry(pos, entry.clone());
                self.flush_db(now)?;
                Ok(vec![entry])
            }
            Event::TurnRef(reference) => {
                let user = self.user_entry.as_mut().ok_or("conflict")?;
                user.entry["agentRef"] = json!(sanitize_id(reference).ok_or(INVALID)?);
                let (pos, entry) = (user.pos, user.entry.clone());
                self.stage_entry(pos, entry);
                self.flush_db(now)?;
                Ok(Vec::new())
            }
            Event::Session(session_id) => {
                let clean = sanitize_id(session_id).ok_or(INVALID)?;
                if self.rewinding {
                    self.accept_rewind(clean, now)?;
                    return Ok(Vec::new());
                }
                if self.acp_session_id != clean {
                    self.acp_session_id = clean.to_owned();
                    self.resume = Some(clean.to_owned());
                    self.dirty_header = true;
                    self.flush_db(now)?;
                    self.save_session_index(now, IndexUpdate::MetadataOnly)?;
                }
                Ok(Vec::new())
            }
            Event::Text(chunk) => {
                if chunk.is_empty() {
                    return Ok(Vec::new());
                }
                let mut changed = Vec::new();
                if let Some(closed) = self.close_thought(now) {
                    changed.push(closed);
                }
                let (pos, entry, added) = if let Some(agent) = self.open_agent.as_mut() {
                    let added = append_markdown(&mut agent.entry, chunk)?;
                    (agent.pos, agent.entry.clone(), added)
                } else {
                    let id = self.alloc_entry_id();
                    let pos = self.alloc_pos();
                    let body = truncate_utf8(chunk, MAX_ENTRY_TEXT_BYTES);
                    let mut entry = json!({
                        "kind": "agent",
                        "id": &id,
                        "markdown": body,
                        "attachments": [],
                        "streaming": true,
                    });
                    if now > 0 {
                        entry["at"] = json!(now);
                    }
                    self.last_agent_entry_id = Some(id);
                    self.open_agent = Some(TrackedEntry {
                        pos,
                        entry: entry.clone(),
                    });
                    (pos, entry, body.len())
                };
                self.stage_bytes(pos, entry.clone(), added);
                changed.push(entry);
                self.maybe_flush(now)?;
                Ok(changed)
            }
            Event::Reasoning(chunk) => {
                if chunk.is_empty() {
                    return Ok(Vec::new());
                }
                let mut changed = Vec::new();
                if let Some(closed) = self.close_agent() {
                    changed.push(closed);
                }
                let (pos, entry, added) = if let Some(thought) = self.open_thought.as_mut() {
                    let added = append_markdown(&mut thought.entry, chunk)?;
                    (thought.pos, thought.entry.clone(), added)
                } else {
                    let id = self.alloc_entry_id();
                    let pos = self.alloc_pos();
                    let body = truncate_utf8(chunk, MAX_ENTRY_TEXT_BYTES);
                    let entry = json!({
                        "kind": "thought",
                        "id": &id,
                        "markdown": body,
                        "streaming": true,
                    });
                    self.last_agent_entry_id = Some(id);
                    self.open_thought = Some(TrackedThought {
                        pos,
                        started_at: now,
                        entry: entry.clone(),
                    });
                    (pos, entry, body.len())
                };
                self.stage_bytes(pos, entry.clone(), added);
                changed.push(entry);
                self.maybe_flush(now)?;
                Ok(changed)
            }
            Event::Tool {
                id,
                title,
                body,
                status,
            } => {
                let mut changed = Vec::new();
                let key = sanitize_id(id)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("__tool_{}", self.next_pos));
                let clean_title = sanitize_short_text(title, MAX_TOOL_TITLE_BYTES)
                    .unwrap_or_else(|| "Tool call".to_owned());
                let norm_status = normalize_tool_status(status);
                let clipped_body = truncate_utf8(body, MAX_ENTRY_TEXT_BYTES);

                let (pos, entry) = if let Some(existing) = self.tools.get_mut(&key) {
                    if !title.trim().is_empty() {
                        existing.entry["title"] = json!(&clean_title);
                        existing.entry["toolKind"] = json!(infer_tool_kind(&clean_title));
                    }
                    existing.entry["status"] = json!(norm_status);
                    if !clipped_body.is_empty() {
                        existing.entry["content"] = json!([{
                            "type": "markdown",
                            "markdown": clipped_body,
                        }]);
                    }
                    (existing.pos, existing.entry.clone())
                } else {
                    self.close_streams(now, &mut changed);
                    let entry_id = self.alloc_entry_id();
                    let pos = self.alloc_pos();
                    let content = if clipped_body.is_empty() {
                        Vec::new()
                    } else {
                        vec![json!({
                            "type": "markdown",
                            "markdown": clipped_body,
                        })]
                    };
                    let entry = json!({
                        "kind": "tool",
                        "id": &entry_id,
                        "title": &clean_title,
                        "toolKind": infer_tool_kind(&clean_title),
                        "status": norm_status,
                        "content": content,
                        "locations": [],
                        "permission": Value::Null,
                        "permissionResult": Value::Null,
                    });
                    self.last_agent_entry_id = Some(entry_id);
                    self.tools.insert(
                        key,
                        TrackedEntry {
                            pos,
                            entry: entry.clone(),
                        },
                    );
                    (pos, entry)
                };
                self.stage_entry(pos, entry.clone());
                changed.push(entry);
                if matches!(norm_status, "completed" | "failed" | "cancelled") {
                    self.flush_db(now)?;
                } else {
                    self.maybe_flush(now)?;
                }
                Ok(changed)
            }
            Event::Permission {
                request,
                title,
                detail,
                options,
            } => {
                let req_id = sanitize_id(request).ok_or(INVALID)?;
                let normalized = normalize_permission_options(options)?;
                let clean_title = sanitize_short_text(title, MAX_TOOL_TITLE_BYTES)
                    .unwrap_or_else(|| "Permission requested".to_owned());
                let clean_detail = truncate_utf8(detail.trim(), MAX_DETAIL_BYTES);

                let mut changed = Vec::new();
                let pending = json!({
                    "requestId": req_id,
                    "options": &normalized,
                });

                let (pos, entry) = if let Some(existing) = self.permissions.get_mut(req_id) {
                    if existing.answered {
                        return Err("conflict");
                    }
                    existing.options = normalized;
                    existing.entry["title"] = json!(&clean_title);
                    existing.entry["toolKind"] = json!(infer_tool_kind(&clean_title));
                    existing.entry["permission"] = pending;
                    if !clean_detail.is_empty() {
                        existing.entry["description"] = json!(&clean_detail);
                    } else {
                        forget(&mut existing.entry, "description");
                    }
                    (existing.pos, existing.entry.clone())
                } else {
                    self.close_streams(now, &mut changed);
                    let entry_id = self.alloc_entry_id();
                    let pos = self.alloc_pos();
                    let mut entry = json!({
                        "kind": "tool",
                        "id": &entry_id,
                        "title": &clean_title,
                        "toolKind": infer_tool_kind(&clean_title),
                        "status": "pending",
                        "content": [],
                        "locations": [],
                        "permission": pending,
                        "permissionResult": Value::Null,
                    });
                    if !clean_detail.is_empty() {
                        entry["description"] = json!(&clean_detail);
                    }
                    self.last_agent_entry_id = Some(entry_id);
                    self.permissions.insert(
                        req_id.to_owned(),
                        TrackedPermission {
                            pos,
                            options: normalized,
                            answered: false,
                            entry: entry.clone(),
                        },
                    );
                    (pos, entry)
                };
                self.waiting_for_user = true;
                self.stage_entry(pos, entry.clone());
                changed.push(entry);
                self.flush_db(now)?;
                Ok(changed)
            }
            Event::Usage(val) => {
                if self.apply_usage(val, now) {
                    self.dirty_header = true;
                    self.maybe_flush(now)?;
                }
                Ok(Vec::new())
            }
        }
    }

    pub fn matches_permission(&self, entry: &str, request: &str) -> bool {
        self.permissions
            .get(request)
            .is_some_and(|p| !p.answered && p.entry["id"] == entry)
    }

    /// Records the user's answer to a pending permission request and flushes immediately.
    pub fn choose(
        &mut self,
        request: &str,
        option: &str,
        now: u64,
    ) -> Result<Vec<Value>, &'static str> {
        if self.phase != TurnPhase::Running {
            return Err("conflict");
        }
        if now > MAX_SAFE_INT {
            return Err(INVALID);
        }
        let req_id = sanitize_id(request).ok_or(INVALID)?;
        let opt_id = sanitize_id(option).ok_or(INVALID)?;

        let perm = self.permissions.get_mut(req_id).ok_or("not_found")?;
        if perm.answered {
            return Err("conflict");
        }
        let chosen = perm
            .options
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(opt_id))
            .ok_or(INVALID)?;
        let kind = chosen
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(INVALID)?
            .to_owned();
        let name = chosen
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(opt_id)
            .to_owned();
        let approved = matches!(kind.as_str(), "allow_once" | "allow_always");

        perm.answered = true;
        perm.entry["permission"] = Value::Null;
        perm.entry["permissionResult"] = json!({
            "optionId": opt_id,
            "kind": kind,
            "name": name,
        });
        perm.entry["status"] = json!(if approved { "in_progress" } else { "failed" });
        let pos = perm.pos;
        let snapshot = perm.entry.clone();

        self.waiting_for_user = self.permissions.values().any(|p| !p.answered);
        self.stage_entry(pos, snapshot.clone());
        self.flush_db(now)?;
        Ok(vec![snapshot])
    }

    /// Settles all open entries, records completion/cancellation/failure/interruption,
    /// and flushes both `threads.db` and `sessions.json`.
    pub fn finish(
        &mut self,
        outcome: Result<Outcome, &'static str>,
        now: u64,
    ) -> Result<Vec<Value>, &'static str> {
        if self.phase != TurnPhase::Running {
            return Err("conflict");
        }
        if now > MAX_SAFE_INT {
            return Err(INVALID);
        }

        let was_waiting_for_user = self.waiting_for_user;
        self.waiting_for_user = false;
        let completed_ok = matches!(outcome, Ok(Outcome::Completed));
        let perm_settle_result = match outcome {
            Ok(Outcome::Cancelled) => "cancelled",
            _ => "withdrawn",
        };

        let mut settled_map: BTreeMap<i64, Value> = BTreeMap::new();
        if let Some(mut agent) = self.open_agent.take()
            && settle_entry_in_place(&mut agent.entry, None, perm_settle_result)
        {
            settled_map.insert(agent.pos, agent.entry);
        }
        if let Some(mut thought) = self.open_thought.take() {
            let duration = now.saturating_sub(thought.started_at);
            if settle_entry_in_place(&mut thought.entry, Some(duration), perm_settle_result) {
                settled_map.insert(thought.pos, thought.entry);
            }
        }
        for tool in self.tools.values_mut() {
            if settle_entry_in_place(&mut tool.entry, None, perm_settle_result) {
                settled_map.insert(tool.pos, tool.entry.clone());
            }
        }
        for perm in self.permissions.values_mut() {
            if !perm.answered {
                perm.answered = true;
                if settle_entry_in_place(&mut perm.entry, None, perm_settle_result) {
                    settled_map.insert(perm.pos, perm.entry.clone());
                }
            } else if perm.entry.get("status").and_then(Value::as_str) == Some("in_progress") {
                perm.entry["status"] = json!(if completed_ok {
                    "completed"
                } else {
                    "cancelled"
                });
                settled_map.insert(perm.pos, perm.entry.clone());
            }
        }

        let mut changed = Vec::with_capacity(settled_map.len() + 1);
        for (pos, entry) in settled_map {
            self.stage_entry(pos, entry.clone());
            changed.push(entry);
        }

        let duration_ms = now.saturating_sub(self.turn_started_at);
        let index_update = match outcome {
            Ok(Outcome::Completed) => {
                let entry = self.build_turn_end("end_turn", duration_ms);
                let pos = self.alloc_pos();
                self.stage_entry(pos, entry.clone());
                changed.push(entry);
                IndexUpdate::Finished {
                    last_turn: json!({
                        "reason": "end_turn",
                        "endedAt": now,
                        "workedMs": duration_ms,
                    }),
                }
            }
            Ok(Outcome::Cancelled) => {
                let entry = self.build_turn_end("cancelled", duration_ms);
                let pos = self.alloc_pos();
                self.stage_entry(pos, entry.clone());
                changed.push(entry);
                IndexUpdate::Finished {
                    last_turn: json!({
                        "reason": "cancelled",
                        "endedAt": now,
                        "workedMs": duration_ms,
                    }),
                }
            }
            Err(code) => {
                if let Some(reason) = interruption_reason(code) {
                    let mut interrupted = json!({
                        "at": now,
                        "reason": reason,
                    });
                    if was_waiting_for_user {
                        interrupted["waitingForUser"] = json!(true);
                    }
                    IndexUpdate::Interrupted { interrupted }
                } else {
                    let notice = self.build_failure_notice(code);
                    let pos = self.alloc_pos();
                    self.stage_entry(pos, notice.clone());
                    changed.push(notice);
                    IndexUpdate::Finished {
                        last_turn: json!({
                            "reason": "failed",
                            "endedAt": now,
                            "workedMs": duration_ms,
                            "error": sanitize_error_code(code),
                        }),
                    }
                }
            }
        };

        self.commit_pending_options();
        self.dirty_header = true;
        self.flush_db(now)?;
        self.save_session_index(now, index_update)?;

        self.phase = TurnPhase::Finished;
        Ok(changed)
    }

    /// Available only after both transcript and session index have committed.
    pub fn take_usage_record(&mut self) -> Option<UsageRecord> {
        if self.phase != TurnPhase::Finished {
            return None;
        }
        Some(UsageRecord {
            entry: self.usage_entry.take()?,
            agent: self.agent.clone(),
            project: std::mem::take(&mut self.project),
            session: self.session_id.clone(),
            acp_session: self.acp_session_id.clone(),
            at: self.last_flush_at as i64,
            models: std::mem::take(&mut self.turn_usage_models),
        })
    }

    fn alloc_entry_id(&mut self) -> String {
        loop {
            self.next_entry_num = self.next_entry_num.saturating_add(1);
            let candidate = format!("e:{}", self.next_entry_num);
            if self.existing_ids.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    fn alloc_pos(&mut self) -> i64 {
        let pos = self.next_pos;
        self.next_pos = self.next_pos.saturating_add(1);
        pos
    }

    fn stage_entry(&mut self, pos: i64, entry: Value) {
        let bytes = entry.to_string().len().max(64);
        self.stage_bytes(pos, entry, bytes);
    }

    fn stage_bytes(&mut self, pos: i64, entry: Value, bytes: usize) {
        self.dirty_bytes = self.dirty_bytes.saturating_add(bytes);
        self.dirty_entries.insert(pos, entry);
    }

    fn close_agent(&mut self) -> Option<Value> {
        let mut agent = self.open_agent.take()?;
        if settle_entry_in_place(&mut agent.entry, None, "withdrawn") {
            self.stage_bytes(agent.pos, agent.entry.clone(), 0);
            return Some(agent.entry);
        }
        None
    }

    fn close_thought(&mut self, now: u64) -> Option<Value> {
        let mut thought = self.open_thought.take()?;
        let duration = now.saturating_sub(thought.started_at);
        if settle_entry_in_place(&mut thought.entry, Some(duration), "withdrawn") {
            self.stage_bytes(thought.pos, thought.entry.clone(), 0);
            return Some(thought.entry);
        }
        None
    }

    // Updates to earlier entries can arrive mid-word. Only new entries interrupt the stream.
    fn close_streams(&mut self, now: u64, changed: &mut Vec<Value>) {
        if let Some(closed) = self.close_thought(now) {
            changed.push(closed);
        }
        if let Some(closed) = self.close_agent() {
            changed.push(closed);
        }
    }

    fn maybe_flush(&mut self, now: u64) -> ResultOf<()> {
        let elapsed = now.saturating_sub(self.last_flush_at);
        if elapsed >= FLUSH_INTERVAL_MS
            || self.dirty_bytes >= FLUSH_BYTES_THRESHOLD
            || self.dirty_entries.len() >= FLUSH_ENTRY_THRESHOLD
        {
            self.flush_db(now)?;
        }
        Ok(())
    }

    fn flush_db(&mut self, now: u64) -> ResultOf<()> {
        if self.dirty_entries.is_empty() && !self.dirty_header && self.pending_blobs.is_empty() {
            return Ok(());
        }
        let conn = self.conn.as_mut().ok_or(FAILED)?;
        let mut next_pos = self.next_pos;
        if let Some((&max_pos, _)) = self.dirty_entries.last_key_value() {
            next_pos = next_pos.max(max_pos.saturating_add(1));
        }

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        // Side questions commit independently while this writer streams. Merge
        // their field under the write lock, including an explicit clear.
        let changed: Option<(i64, String)> = tx
            .query_row(
                "SELECT updated_at, session_json FROM threads WHERE session_id=?1 AND updated_at<>?2",
                params![self.session_id, self.thread_updated_at],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| FAILED)?;
        let mut version = self.thread_updated_at;
        if let Some((updated, raw)) = changed {
            if raw.len() > 4 * 1024 * 1024 || updated < version {
                return Err("conflict");
            }
            let saved: Value = serde_json::from_str(&raw).map_err(|_| "invalid_thread")?;
            check_turn_state(&saved)?;
            self.stored_session["sideChat"] = saved["sideChat"].clone();
            version = updated;
        }
        let session_json = serde_json::to_string(&self.stored_session).map_err(|_| FAILED)?;
        if session_json.len() > 4 * 1024 * 1024 {
            return Err("thread_too_large");
        }
        let next_updated_at = (now as i64).max(version.saturating_add(1));
        tx.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(session_id) DO UPDATE SET \
               agent_id = excluded.agent_id, \
               acp_session_id = excluded.acp_session_id, \
               session_json = excluded.session_json, \
               next_pos = excluded.next_pos, \
               updated_at = excluded.updated_at",
            params![
                self.session_id.as_str(),
                self.agent.as_str(),
                self.acp_session_id.as_str(),
                session_json.as_str(),
                next_pos,
                next_updated_at
            ],
        )
        .map_err(|_| FAILED)?;

        if !self.pending_blobs.is_empty() {
            let mut stmt = tx
                .prepare("INSERT OR IGNORE INTO blobs (session_id, hash, mime, data) VALUES (?1,?2,?3,?4)")
                .map_err(|_| FAILED)?;
            for (hash, mime, data) in &self.pending_blobs {
                stmt.execute(params![&self.session_id, hash, *mime, data])
                    .map_err(|_| FAILED)?;
            }
        }

        if !self.dirty_entries.is_empty() {
            let update_sql = if self.has_json_zstd {
                "UPDATE entries SET json = ?1, json_zstd = NULL \
                 WHERE session_id = ?2 AND pos = ?3 AND entry_id = ?4"
            } else {
                "UPDATE entries SET json = ?1 \
                 WHERE session_id = ?2 AND pos = ?3 AND entry_id = ?4"
            };
            let insert_sql = if self.has_json_zstd {
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)"
            } else {
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            };
            let mut update_stmt = tx.prepare(update_sql).map_err(|_| FAILED)?;
            let mut prev_stmt = tx
                .prepare(
                    "SELECT kind = 'turn_end', turn FROM entries \
                     WHERE session_id = ?1 AND pos < ?2 ORDER BY pos DESC LIMIT 1",
                )
                .map_err(|_| FAILED)?;
            let mut insert_stmt = tx.prepare(insert_sql).map_err(|_| FAILED)?;

            for (&pos, entry) in &self.dirty_entries {
                let entry_id = entry.get("id").and_then(Value::as_str).ok_or(FAILED)?;
                let kind = entry.get("kind").and_then(Value::as_str).ok_or(FAILED)?;
                let raw = serde_json::to_string(entry).map_err(|_| FAILED)?;
                let updated = update_stmt
                    .execute(params![raw, self.session_id.as_str(), pos, entry_id])
                    .map_err(|_| FAILED)?;
                if updated != 0 {
                    continue;
                }
                let steered = kind == "user" && entry.get("steered") == Some(&Value::Bool(true));
                let turn = if kind == "user" && !steered {
                    pos
                } else {
                    let prior: Option<(bool, i64)> = prev_stmt
                        .query_row(params![self.session_id.as_str(), pos], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()
                        .map_err(|_| FAILED)?;
                    match prior {
                        None => pos,
                        Some((true, _)) if kind != "user" => pos,
                        Some((_, t)) => t,
                    }
                };
                insert_stmt
                    .execute(params![
                        self.session_id.as_str(),
                        pos,
                        turn,
                        entry_id,
                        kind,
                        raw
                    ])
                    .map_err(|_| FAILED)?;
            }
        }

        tx.commit().map_err(|_| FAILED)?;
        self.next_pos = next_pos;
        self.thread_updated_at = next_updated_at;
        self.dirty_entries.clear();
        self.pending_blobs.clear();
        self.dirty_header = false;
        self.dirty_bytes = 0;
        self.last_flush_at = now;
        Ok(())
    }

    fn save_session_index(&mut self, now: u64, update: IndexUpdate) -> ResultOf<()> {
        let mut store = Index::sessions(&self.profile).map_err(|_| FAILED)?;
        let rows = store.value["sessions"].as_array_mut().ok_or(FAILED)?;
        let row = rows
            .iter_mut()
            .find(|r| r["id"] == self.session_id)
            .ok_or("conflict")?;

        if row["agentId"] != self.agent {
            if !matches!(update, IndexUpdate::TurnStart)
                || self
                    .handoff_from
                    .as_ref()
                    .is_none_or(|from| row["agentId"] != *from)
            {
                return Err("conflict");
            }
            row["agentId"] = json!(&self.agent);
            for key in [
                "model",
                "config",
                "provider",
                "explicitOfficial",
                "branchLeafId",
                "lastTurn",
                "memorySentTo",
                "memorySentAt",
            ] {
                forget(row, key);
            }
            if let Some(model) = self
                .model
                .as_deref()
                .filter(|m| m.starts_with("kettu-provider:"))
            {
                let launch = crate::desktop::providers::resolve_launch(
                    &self.profile,
                    &self.agent,
                    Some(model),
                )?
                .ok_or(RESTRICTED)?;
                row["provider"] = launch.selection;
            }
        }
        row["acpSessionId"] = json!(&self.acp_session_id);
        let prev_updated = row
            .get("updatedAt")
            .and_then(json_safe_nonneg_u64)
            .unwrap_or(0);
        let next_updated = prev_updated.max(now);
        row["updatedAt"] = json!(next_updated);
        let prev_viewed = row
            .get("lastViewedAt")
            .and_then(json_safe_nonneg_u64)
            .unwrap_or(0);
        row["lastViewedAt"] = json!(prev_viewed.max(next_updated));

        if let Some(title) = self.derived_title.as_deref()
            && row.get("customTitle").is_none_or(Value::is_null)
            && row
                .get("title")
                .and_then(Value::as_str)
                .is_none_or(|t| title_without_ahead(t).trim().is_empty())
        {
            row["title"] = json!(title);
        } else if matches!(update, IndexUpdate::TurnStart) {
            self.derived_title = None;
        }

        if let Some(model) = self.model.as_deref() {
            if let Some(encoded) = model.strip_prefix("kettu-provider:") {
                let (provider, selected) = encoded.split_once('/').ok_or(RESTRICTED)?;
                if row["provider"]["providerId"] != provider {
                    return Err("conflict");
                }
                row["provider"]["model"] = json!(selected);
            }
            row["model"] = json!(model);
        }
        sync_row_config_overrides(
            row,
            self.model.as_deref(),
            self.mode.as_deref(),
            self.effort.as_deref(),
        );

        match update {
            IndexUpdate::TurnStart => {
                if let Some(expected) = &self.limit_turn {
                    if row["lastTurn"] != *expected {
                        return Err("conflict");
                    }
                    forget(row, "manualContinue");
                    forget(row, "lastTurn");
                }
                if let Some(entry) = &self.queued_entry {
                    let queue = row["queue"].as_array_mut().ok_or("conflict")?;
                    let pos = queue
                        .iter()
                        .position(|v| v["id"] == *entry)
                        .ok_or("conflict")?;
                    queue.remove(pos);
                    if queue.is_empty() {
                        forget(row, "queue")
                    }
                }
                if self.had_interrupted {
                    forget(row, "interrupted");
                }
            }
            IndexUpdate::MetadataOnly => {}
            IndexUpdate::Finished { last_turn } => {
                if self.agent == "pi" {
                    forget(row, "branchLeafId")
                }
                forget(row, "interrupted");
                row["lastTurn"] = last_turn;
            }
            IndexUpdate::Interrupted { interrupted } => {
                row["interrupted"] = interrupted;
            }
        }

        parse_sessions_file(&json!({"version": 1, "sessions": [&*row]})).map_err(|_| FAILED)?;
        store.save().map_err(|err| {
            if err == "conflict" {
                "conflict"
            } else {
                FAILED
            }
        })
    }

    fn apply_usage(&mut self, val: &Value, now: u64) -> bool {
        let Some(obj) = val.as_object() else {
            return false;
        };
        let mut changed = false;

        if let Some(model) = obj
            .get("model")
            .and_then(Value::as_str)
            .and_then(sanitize_id)
            && self.model.as_deref() != Some(model)
            && !self
                .model
                .as_deref()
                .is_some_and(|id| id.starts_with("kettu-provider:"))
            && !model.starts_with("kettu-provider:")
        {
            self.model = Some(model.to_owned());
            sync_config_controls(
                &mut self.stored_session,
                self.model.as_deref(),
                self.mode.as_deref(),
                self.effort.as_deref(),
            );
            changed = true;
        }

        let state = self.session_usage.get_or_insert_with(Default::default);
        if let Some(mut step) = state.apply_event(obj, now) {
            changed = true;
            if let Some(last_req) = step.last_request.take() {
                self.stored_session["lastRequest"] = last_req;
            }
            if step.has_tokens() {
                let model_name = obj
                    .get("model")
                    .and_then(Value::as_str)
                    .and_then(sanitize_id)
                    .or(self.model.as_deref())
                    .unwrap_or_default();
                let bucket = self
                    .turn_usage_models
                    .entry(model_name.to_owned())
                    .or_default();
                bucket.add(step);
            }
        }

        if changed {
            self.stored_session["usage"] = state.to_json();
        }
        changed
    }

    fn build_turn_end(&mut self, stop_reason: &str, duration_ms: u64) -> Value {
        let id = self.alloc_entry_id();
        let mut entry = json!({
            "kind": "turn_end",
            "id": id,
            "stopReason": stop_reason,
            "durationMs": duration_ms,
            "after": &self.last_agent_entry_id,
        });
        if let Some(used) = self
            .session_usage
            .as_ref()
            .map(|u| u.used)
            .filter(|&u| u > 0)
        {
            entry["used"] = json!(used);
        }
        if let Some(usage) = build_turn_usage(&self.turn_usage_models) {
            self.usage_entry = Some(id);
            entry["usage"] = usage;
        }
        entry
    }

    fn build_failure_notice(&mut self, code: &str) -> Value {
        let id = self.alloc_entry_id();
        let safe_code = sanitize_error_code(code);
        let title = match safe_code {
            "auth_required" => "Sign in required",
            "agent_unavailable" => "Agent unavailable",
            "turn_timeout" => "Turn timed out",
            "connection_closed" => "Agent disconnected",
            _ => "Turn failed",
        };
        json!({
            "kind": "notice",
            "id": id,
            "severity": "error",
            "title": title,
            "description": safe_code,
            "cause": "turn_failed",
            "after": &self.last_agent_entry_id,
        })
    }
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writer")
            .field("agent", &self.agent)
            .field("resume", &self.resume)
            .field("phase", &self.phase)
            .field("next_pos", &self.next_pos)
            .finish()
    }
}

enum IndexUpdate {
    TurnStart,
    MetadataOnly,
    Finished { last_turn: Value },
    Interrupted { interrupted: Value },
}

fn append_markdown(entry: &mut Value, chunk: &str) -> ResultOf<usize> {
    let Value::String(markdown) = &mut entry["markdown"] else {
        return Err(FAILED);
    };
    let remaining = MAX_ENTRY_TEXT_BYTES.saturating_sub(markdown.len());
    let added = chunk.floor_char_boundary(remaining);
    markdown.push_str(&chunk[..added]);
    Ok(added)
}

fn interruption_reason(code: &str) -> Option<&'static str> {
    match code {
        "interrupted" | "restart" => Some("restart"),
        "crash" => Some("crash"),
        "update" => Some("update"),
        _ => None,
    }
}

fn sanitize_error_code(code: &str) -> &'static str {
    match code {
        "agent_unavailable" => "agent_unavailable",
        "auth_required" => "auth_required",
        "unsupported_agent" => "unsupported_agent",
        "session_busy" => "session_busy",
        "project_unavailable" => "project_unavailable",
        "invalid_request" => "invalid_request",
        "conflict" => "conflict",
        "request_failed" => "request_failed",
        "timeout" => "timeout",
        "turn_timeout" => "turn_timeout",
        "connection_closed" => "connection_closed",
        _ => "turn_failed",
    }
}

fn sync_row_config_overrides(
    row: &mut Value,
    model: Option<&str>,
    mode: Option<&str>,
    effort: Option<&str>,
) {
    if model.is_none() && mode.is_none() && effort.is_none() {
        return;
    }
    if !row.get("config").is_some_and(Value::is_object) {
        row["config"] = json!({});
    }
    let Some(cfg) = row.get_mut("config").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(m) = model {
        cfg.insert("model".to_owned(), json!(m));
    }
    if let Some(m) = mode {
        cfg.insert("mode".to_owned(), json!(m));
    }
    if let Some(e) = effort {
        cfg.insert("thought_level".to_owned(), json!(e));
    }
}

type PendingBlob = (String, &'static str, Vec<u8>);

pub struct TurnContent {
    text: String,
    items: Vec<Value>,
    blobs: Vec<PendingBlob>,
    queued_media: Vec<crate::desktop::runtime::attachments::Attachments>,
}

/// Keep the validated history entries until the writer can commit them with the blobs.
pub fn user_content(submission: &Value) -> Result<TurnContent, &'static str> {
    let (items, blobs) = build_user_content(submission)?;
    let text = submission["text"].as_str().ok_or(INVALID)?.to_owned();
    Ok(TurnContent {
        text,
        items,
        blobs,
        queued_media: Vec::new(),
    })
}

fn build_user_content(sub: &Value) -> ResultOf<(Vec<Value>, Vec<PendingBlob>)> {
    let obj = sub.as_object().ok_or(INVALID)?;
    let text = obj.get("text").and_then(Value::as_str).ok_or(INVALID)?;
    if text.contains('\0') || utf16_len(text) > MAX_PROMPT_UNITS {
        return Err(INVALID);
    }
    for (k, v) in obj {
        match k.as_str() {
            "text" | "attachments" => {}
            "terminalRefs" | "hostMentions" if v.is_array() => {
                if !v.as_array().is_some_and(Vec::is_empty) {
                    return Err("unresolved_reference");
                }
            }
            "quickReply" | "unarchive" if v == false => {}
            "quickReply" if v == true => return Err("invalid_entry"),
            "unarchive" if v == true => return Err("session_closed"),
            _ => return Err(INVALID),
        }
    }
    let Some(raw_att) = obj.get("attachments") else {
        return if text.trim().is_empty() {
            Err(INVALID)
        } else {
            Ok((vec![json!({"type":"text","text":text})], Vec::new()))
        };
    };
    let arr = raw_att
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 20)
        .ok_or(INVALID)?;
    let mut items: Vec<Value> = (!text.is_empty())
        .then(|| json!({"type":"text","text":text}))
        .into_iter()
        .collect();
    let (mut blobs, max_b64) = (Vec::new(), 4 * (IMAGE_BYTES as usize).div_ceil(3));
    let mut budgets = [text.len() as u64, 0, 0, 0];
    for (idx, raw) in arr.iter().enumerate() {
        items.push(translate_att(idx, raw, max_b64, &mut budgets, &mut blobs)?);
    }
    if budgets[3] > max_b64.saturating_add(4 * arr.len()) as u64 {
        return Err(INVALID);
    }
    Ok((items, blobs))
}

fn translate_att(
    idx: usize,
    raw: &Value,
    max_b64: usize,
    b: &mut [u64; 4],
    blobs: &mut Vec<(String, &'static str, Vec<u8>)>,
) -> ResultOf<Value> {
    let o = raw.as_object().ok_or(INVALID)?;
    let s = |k| o.get(k).and_then(Value::as_str).ok_or(INVALID);
    let u = |k| {
        o.get(k)
            .and_then(Value::as_u64)
            .filter(|&n| n <= MAX_SAFE_INT)
            .ok_or(INVALID)
    };
    let keys = |req: &[&str], opt: Option<&str>| {
        let n = req.len() + usize::from(opt.is_some_and(|k| o.contains_key(k)));
        (o.len() == n && req.iter().all(|k| o.contains_key(*k)))
            .then_some(())
            .ok_or(INVALID)
    };
    let kind = s("kind")?;
    let (t, name, uri, mime, size, sent, thumb, blob, anim) = match kind {
        "folder" | "file" | "image" | "local" | "localImage" => {
            let (img, loc, dir) = (
                matches!(kind, "image" | "localImage"),
                matches!(kind, "local" | "localImage"),
                kind == "folder",
            );
            let pk = if loc { "localPath" } else { "path" };
            let file_keys = ["kind", pk, "size", "modified"];
            keys(
                if dir { &["kind", "path"] } else { &file_keys },
                img.then_some("thumb"),
            )?;
            let raw_p = s(pk)?;
            let name = safe_path(raw_p, loc)?;
            if !dir {
                u("modified")?;
            }
            if img {
                let (sz, th) = (u("size")?, opt_thumb(o.get("thumb"))?);
                let m = ext_info(name)
                    .0
                    .filter(|m| m.starts_with("image/") && *m != "image/svg+xml" && sz > 0)
                    .ok_or(INVALID)?;
                b[2] = b[2].saturating_add(sz);
                b[0] = b[0].saturating_add(sz.saturating_mul(4).div_ceil(3));
                if sz > IMAGE_BYTES || b[2] > ATTACHMENT_BYTES || b[0] > ATTACHMENT_BYTES {
                    return Err("text_too_long");
                }
                // Local paths are private. The transcript keeps optional thumbnail
                // metadata only, while the runtime independently resolves the image.
                (
                    "image",
                    name,
                    (!loc).then_some(raw_p),
                    Some(m),
                    Some(sz),
                    "image",
                    th,
                    None,
                    false,
                )
            } else {
                let sz = if dir || (loc && o.get("size") == Some(&Value::Null)) {
                    None
                } else {
                    Some(u("size")?)
                };
                (
                    if sz.is_some() { "file" } else { "folder" },
                    name,
                    None,
                    sz.and_then(|_| ext_info(name).0),
                    sz,
                    "linked",
                    None,
                    None,
                    false,
                )
            }
        }
        "copy" | "picture" => {
            let pic = kind == "picture";
            keys(&["kind", "name", "data"], pic.then_some("thumb"))?;
            let (name, data) = (s("name")?, s("data")?);
            if utf16_len(name) > 255 || name.contains(['/', '\\']) || data.len() > max_b64 {
                return Err(INVALID);
            }
            safe_path(name, false)?;
            let th = if pic {
                opt_thumb(o.get("thumb"))?
            } else {
                None
            };
            b[3] = b[3].saturating_add(data.len() as u64);
            let bytes = BASE64.decode(data).map_err(|_| INVALID)?;
            if BASE64.encode(&bytes) != data {
                return Err(INVALID);
            }
            let sz = bytes.len() as u64;
            (b[1], b[2]) = (b[1].saturating_add(sz), b[2].saturating_add(sz));
            if b[1] > IMAGE_BYTES || b[2] > ATTACHMENT_BYTES {
                return Err("text_too_long");
            }
            if let Some(m) = img_magic(&bytes) {
                let anim = m == "image/gif" && is_animated_gif(&bytes);
                if !anim {
                    b[0] = b[0].saturating_add(sz.saturating_mul(4).div_ceil(3));
                    if b[0] > ATTACHMENT_BYTES {
                        return Err("text_too_long");
                    }
                }
                let h =
                    Sha256::digest(&bytes)
                        .iter()
                        .fold(String::with_capacity(64), |mut s, x| {
                            let _ = write!(s, "{x:02x}");
                            s
                        });
                blobs.push((h.clone(), m, bytes));
                (
                    "image",
                    name,
                    None,
                    Some(m),
                    Some(sz),
                    if anim { "linked" } else { "image" },
                    th,
                    Some(h),
                    anim,
                )
            } else if pic {
                return Err(INVALID);
            } else {
                let utf8 = (sz <= 256 * 1024 && !bytes[..bytes.len().min(8_000)].contains(&0))
                    .then(|| std::str::from_utf8(&bytes).ok())
                    .flatten();
                if utf8.is_some_and(|t| crate::desktop::files::redact_log_text(t) != t) {
                    return Err(RESTRICTED);
                }
                let (m, bin) = ext_info(name);
                if utf8.is_some() && !bin {
                    b[0] = b[0].saturating_add(sz);
                    if b[0] > ATTACHMENT_BYTES {
                        return Err("text_too_long");
                    }
                    (
                        "text",
                        name,
                        None,
                        Some(m.unwrap_or("text/plain")),
                        Some(sz),
                        "inline",
                        None,
                        None,
                        false,
                    )
                } else {
                    (
                        "file",
                        name,
                        None,
                        Some(m.unwrap_or("application/octet-stream")),
                        Some(sz),
                        "linked",
                        None,
                        None,
                        false,
                    )
                }
            }
        }
        _ => return Err(INVALID),
    };
    let mut att = json!({
        "id": format!("att:{}", idx + 1), "type": t, "name": name, "uri": uri,
        "mimeType": mime, "size": size, "sent": sent, "thumb": thumb, "blob": blob,
    });
    if anim {
        att["animated"] = json!(true);
    }
    Ok(json!({ "type": "ref", "ref": { "kind": "attachment", "attachment": att } }))
}

fn opt_thumb(val: Option<&Value>) -> ResultOf<Option<&str>> {
    let Some(v) = val else { return Ok(None) };
    let s = v.as_str().ok_or(INVALID)?;
    let rest = s.strip_prefix("data:image/").ok_or(INVALID)?;
    let b64 = ["png;base64,", "jpeg;base64,", "webp;base64,", "gif;base64,"]
        .iter()
        .find_map(|p| rest.strip_prefix(p))
        .ok_or(INVALID)?;
    let body = b64
        .strip_suffix("==")
        .or_else(|| b64.strip_suffix('='))
        .unwrap_or(b64);
    let len = utf16_len(s);
    if len > 256 * 1024
        || body.is_empty()
        || !body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return Err(INVALID);
    }
    Ok((len <= 32_768).then_some(s))
}

fn safe_path(raw: &str, local: bool) -> ResultOf<&str> {
    const SECS: &str = "|.git|.env|.npmrc|.netrc|.pypirc|.git-credentials|.ssh|.aws|.gnupg|id_rsa|id_dsa|id_ecdsa|id_ed25519|credentials.json|";
    const DEVS: &str = "|con|prn|aux|nul|conin$|conout$|";
    if raw.is_empty() || utf16_len(raw) > 4_096 {
        return Err(RESTRICTED);
    }
    let rel = match (local, HOST_IS_WINDOWS) {
        (false, _) => (!raw.contains('\\')).then_some(raw).ok_or(RESTRICTED)?,
        (true, true) => {
            let b = raw.as_bytes();
            (b.len() >= 4
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/'))
            .then(|| &raw[3..])
            .ok_or(RESTRICTED)?
        }
        (true, false) => {
            let r = raw
                .strip_prefix('/')
                .filter(|r| !r.is_empty() && !r.starts_with('/') && !r.contains('\\'))
                .ok_or(RESTRICTED)?;
            (!matches!(r.split('/').next(), Some("dev" | "proc" | "sys")))
                .then_some(r)
                .ok_or(RESTRICTED)?
        }
    };
    if rel.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            || "<>:\"|?*".contains(c)
    }) {
        return Err(RESTRICTED);
    }
    let rel_check = if local && HOST_IS_WINDOWS {
        std::borrow::Cow::Owned(rel.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(rel)
    };
    if crate::desktop::files::redact_log_text(&rel_check) != rel_check.as_ref() {
        return Err(RESTRICTED);
    }
    let (mut prev, mut last) = (false, "");
    for p in rel.split(|c| c == '/' || (local && HOST_IS_WINDOWS && c == '\\')) {
        let lo = p.to_ascii_lowercase();
        let st = lo
            .split_once('.')
            .map_or(lo.as_str(), |(h, _)| h.trim_end_matches(' '));
        let dev = DEVS.contains(&format!("|{st}|"))
            || st
                .strip_prefix("com")
                .or_else(|| st.strip_prefix("lpt"))
                .is_some_and(|t| {
                    t.chars().count() == 1
                        && t.chars()
                            .all(|c| "0123456789\u{00B9}\u{00B2}\u{00B3}".contains(c))
                });
        let sec = lo.starts_with(".env.")
            || SECS.contains(&format!("|{lo}|"))
            || (lo.len() > 4
                && lo.starts_with("git~")
                && lo[4..].bytes().all(|b| b.is_ascii_digit()))
            || [".pem", ".key", ".p12", ".pfx"]
                .iter()
                .any(|e| lo.len() > e.len() && lo.ends_with(e));
        if p.is_empty()
            || utf16_len(p) > 255
            || p.ends_with(['.', ' '])
            || dev
            || sec
            || (prev && lo == "tmp")
        {
            return Err(RESTRICTED);
        }
        (prev, last) = (lo == "attachments", p);
    }
    Ok(last)
}

fn img_magic(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn is_animated_gif(b: &[u8]) -> bool {
    if b.len() < 13 || !(b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) {
        return false;
    }
    let (mut off, mut frames) = (
        13 + usize::from(b[10] & 0x80 != 0) * (3 << ((b[10] & 7) + 1)),
        0_u8,
    );
    while off < b.len() {
        let code = b[off];
        off += 1;
        match code {
            0x3b => break,
            0x00 => continue,
            0x2c if off + 9 <= b.len() => {
                let p = b[off + 8];
                off += 9 + usize::from(p & 0x80 != 0) * (3 << ((p & 7) + 1));
                if off >= b.len() {
                    break;
                }
                frames += 1;
                if frames >= 2 {
                    return true;
                }
                off += 1;
            }
            0x21 if off < b.len() => off += 1,
            _ => break,
        }
        while off < b.len() {
            let sz = usize::from(b[off]);
            off += 1;
            if sz == 0 {
                break;
            }
            let Some(next) = off.checked_add(sz).filter(|&n| n <= b.len()) else {
                return false;
            };
            off = next;
        }
    }
    false
}

fn ext_info(name: &str) -> (Option<&'static str>, bool) {
    const BIN: &str = "|pdf|zip|gz|tar|avif|bmp|heic|tif|tiff|mp3|wav|m4a|ogg|aac|flac|opus|oga|mp4|m4v|mov|webm|mkv|avi|wmv|mpg|mpeg|ogv|docx|xlsx|pptx|7z|rar|wasm|";
    const MAP: &str = "png:image/png,jpg:image/jpeg,jpeg:image/jpeg,gif:image/gif,webp:image/webp,txt:text/plain,log:text/plain,md:text/markdown,markdown:text/markdown,csv:text/csv,html:text/html,htm:text/html,css:text/css,js:text/javascript,mjs:text/javascript,cjs:text/javascript,jsx:text/javascript,ts:text/x-typescript,tsx:text/x-typescript,ets:text/x-typescript,py:text/x-python,go:text/x-go,rs:text/x-rust,java:text/x-java,c:text/x-c,h:text/x-c,cpp:text/x-c++,swift:text/x-swift,json:application/json,xml:application/xml,yaml:application/yaml,yml:application/yaml,toml:application/toml,sql:application/sql,sh:application/x-sh,svg:image/svg+xml,pdf:application/pdf,zip:application/zip";
    let Some(ext) = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
    else {
        return (None, false);
    };
    (
        MAP.split(',')
            .find_map(|p| p.split_once(':').filter(|(k, _)| *k == ext).map(|(_, v)| v)),
        BIN.contains(&format!("|{ext}|")),
    )
}
