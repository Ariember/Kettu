//! Persistent per-row thread replica and incremental GPUI projection.
//!
//! Maintains persistent `SessionView` + `ThreadEntry` state across `sessions.open`,
//! `sessions.page`, `sessions.snapshot`, and `session.patches` batches, reusing
//! [`crate::desktop::history::live::Projection`] for incremental `append` deltas,
//! streaming tool/thinking/assistant rows, and permission cards with cryptographic bindings.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::history::live::Projection;

use super::permissions;
use super::requests::prompt_prefix;
use super::{
    INVALID_REQUEST, MAX_ENTRY_ID_CHARS, json_i64_opt, json_u64_opt, parse_entry_id_str,
    sanitize_host_text, utf16_len,
};

const TOOL_OUTPUT_LIMIT: usize = 64 * 1024;
const MAX_WIRE_INTER_SESSION_TASKS: usize = 32;
const MAX_INTER_SESSION_LABEL_CHARS: usize = 80;
const MAX_INTER_SESSION_TEXT_CHARS: usize = 240;
const MAX_PERMISSION_NOTE_CHARS: usize = 4_000;
const MAX_EDITABLE_QUEUE_CHARS: usize = 64 * 1024;

const FULL_ACCESS_MODES: &[&str] = &[
    "bypassPermissions",
    "fullAccess",
    "agent-full-access",
    "danger-full-access",
    "dangerously-skip-permissions",
    "yolo",
    "full-access",
];

pub(super) enum PatchApplyResult {
    Frame(Value),
    NoChange,
    NeedsResync,
}

/// Persistent thread replica for one bound remote desktop row.
pub(super) struct RemoteThreadReplica {
    session_id: String,
    row_id: usize,
    epoch: u32,
    seq: u64,
    host_epoch: Option<String>,
    older: Option<u64>,
    session: Map<String, Value>,
    order: Vec<String>,
    by_id: HashMap<String, Value>,
    projection: Projection,
    answered_permissions: HashMap<String, String>,
    painted_forms: HashMap<String, Value>,
    last_meta: Option<Value>,
    last_painted_len: usize,
    had_pending_inter_session: bool,
}

impl RemoteThreadReplica {
    pub(super) fn from_snapshot(
        row_id: usize,
        epoch: u32,
        session_id: &str,
        payload: &Value,
        summary_title: Option<&str>,
    ) -> Result<(Self, Value), &'static str> {
        let mut replica = Self {
            session_id: session_id.to_owned(),
            row_id,
            epoch,
            seq: 0,
            host_epoch: None,
            older: None,
            session: Map::new(),
            order: Vec::new(),
            by_id: HashMap::new(),
            projection: Projection::new(session_id, row_id, epoch, 0, false),
            answered_permissions: HashMap::new(),
            painted_forms: HashMap::new(),
            last_meta: None,
            last_painted_len: 0,
            had_pending_inter_session: false,
        };
        let frame = replica.reset_from_snapshot(payload, summary_title)?;
        Ok((replica, frame))
    }

    pub(super) fn reset_from_snapshot(
        &mut self,
        payload: &Value,
        summary_title: Option<&str>,
    ) -> Result<Value, &'static str> {
        let obj = payload.as_object().ok_or("snapshot_failed")?;
        let session_obj = obj
            .get("session")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(id) = session_obj.get("id").and_then(Value::as_str)
            && id != self.session_id
        {
            return Err("snapshot_failed");
        }

        self.session = session_obj;
        self.seq = json_u64_opt(obj.get("seq")).unwrap_or(0);
        self.host_epoch = obj.get("epoch").and_then(Value::as_str).map(str::to_owned);
        self.older = json_u64_opt(obj.get("older"));
        self.order.clear();
        self.by_id.clear();

        if let Some(entries) = obj.get("entries").and_then(Value::as_array) {
            for raw in entries {
                if let Some((id, normalized)) = normalize_entry(raw) {
                    if !self.by_id.contains_key(&id) {
                        self.order.push(id.clone());
                    }
                    self.by_id.insert(id, normalized);
                }
            }
        }
        self.prune_answered_permissions();
        self.rebuild_full_frame(summary_title)
    }

    pub(super) fn prepend_older_page(
        &mut self,
        page: &Value,
        summary_title: Option<&str>,
    ) -> Result<Value, &'static str> {
        let obj = page.as_object().ok_or("page_failed")?;
        let mut added_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(entries) = obj.get("entries").and_then(Value::as_array) {
            for raw in entries {
                if let Some((id, normalized)) = normalize_entry(raw) {
                    if self.by_id.contains_key(&id) || !seen.insert(id.clone()) {
                        continue;
                    }
                    self.by_id.insert(id.clone(), normalized);
                    added_ids.push(id);
                }
            }
        }
        if !added_ids.is_empty() {
            added_ids.extend(self.order.drain(..));
            self.order = added_ids;
        }
        self.older = json_u64_opt(obj.get("older"));
        self.rebuild_full_frame(summary_title)
    }

    pub(super) fn apply_patch_batch(
        &mut self,
        batch: &Map<String, Value>,
        summary_title: Option<&str>,
    ) -> PatchApplyResult {
        if let Some(batch_epoch) = batch.get("epoch").and_then(Value::as_str)
            && let Some(ref cur_epoch) = self.host_epoch
            && batch_epoch != cur_epoch
        {
            return PatchApplyResult::NeedsResync;
        }

        let batch_seq = json_u64_opt(batch.get("seq"));
        if let Some(seq) = batch_seq
            && seq > 0
            && self.seq > 0
        {
            if seq <= self.seq {
                return PatchApplyResult::NoChange;
            }
            let from = json_u64_opt(batch.get("from")).unwrap_or(seq);
            if from != self.seq + 1 {
                return PatchApplyResult::NeedsResync;
            }
        }

        let Some(patches) = batch.get("patches").and_then(Value::as_array) else {
            return PatchApplyResult::NoChange;
        };

        let partial = self.older.is_some();
        let mut changed_ids: Vec<String> = Vec::new();
        let mut changed_set: HashSet<String> = HashSet::new();
        let mut need_full_rebuild = false;
        let mut session_changed = false;

        for patch in patches {
            let Some(pobj) = patch.as_object() else {
                continue;
            };
            let Some(op) = pobj.get("op").and_then(Value::as_str) else {
                continue;
            };
            match op {
                "entry.add" => {
                    let Some(entry_val) = pobj.get("entry") else {
                        continue;
                    };
                    if let Some((id, normalized)) = normalize_entry(entry_val) {
                        if !self.by_id.contains_key(&id) {
                            self.order.push(id.clone());
                        }
                        self.by_id.insert(id.clone(), normalized);
                        if changed_set.insert(id.clone()) {
                            changed_ids.push(id);
                        }
                    }
                }
                "entry.appendText" => {
                    let Some(id) = pobj.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if parse_entry_id_str(id).is_err() {
                        continue;
                    }
                    let Some(delta) = pobj.get("text").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(entry) = self.by_id.get_mut(id) else {
                        if partial {
                            continue;
                        }
                        return PatchApplyResult::NeedsResync;
                    };
                    if append_entry_text(entry, delta) && changed_set.insert(id.to_owned()) {
                        changed_ids.push(id.to_owned());
                    }
                }
                "entry.appendOutput" => {
                    let Some(id) = pobj.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if parse_entry_id_str(id).is_err() {
                        continue;
                    }
                    let Some(delta) = pobj.get("text").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(entry) = self.by_id.get_mut(id) else {
                        if partial {
                            continue;
                        }
                        return PatchApplyResult::NeedsResync;
                    };
                    if append_tool_output(entry, delta) && changed_set.insert(id.to_owned()) {
                        changed_ids.push(id.to_owned());
                    }
                }
                "entry.update" => {
                    let Some(id) = pobj.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if parse_entry_id_str(id).is_err() {
                        continue;
                    }
                    let Some(changes) = pobj.get("changes").and_then(Value::as_object) else {
                        continue;
                    };
                    let Some(entry) = self.by_id.get_mut(id) else {
                        if partial {
                            continue;
                        }
                        return PatchApplyResult::NeedsResync;
                    };
                    if apply_entry_update(entry, changes) && changed_set.insert(id.to_owned()) {
                        changed_ids.push(id.to_owned());
                    }
                }
                "session.update" => {
                    if let Some(changes) = pobj.get("changes").and_then(Value::as_object) {
                        for (k, v) in changes {
                            if k == "id" {
                                continue;
                            }
                            self.session.insert(k.clone(), v.clone());
                            session_changed = true;
                        }
                    }
                }
                "thread.reset" => {
                    self.order.clear();
                    self.by_id.clear();
                    self.older = None;
                    changed_ids.clear();
                    changed_set.clear();
                    need_full_rebuild = true;
                }
                "thread.truncate" => {
                    let Some(id) = pobj.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(at) = self.order.iter().position(|existing| existing == id) else {
                        return PatchApplyResult::NeedsResync;
                    };
                    for dropped in self.order.drain(at..) {
                        self.by_id.remove(&dropped);
                    }
                    changed_ids.clear();
                    changed_set.clear();
                    need_full_rebuild = true;
                }
                _ => {}
            }
        }

        if let Some(seq) = batch_seq
            && seq > 0
        {
            self.seq = seq;
        }
        self.prune_answered_permissions();

        // Changes to a form's hidden mappings do not change the shared
        // single-option projection. Repaint before accepting a new answer.
        if changed_ids
            .iter()
            .any(|id| self.painted_forms.contains_key(id))
        {
            need_full_rebuild = true;
        }
        if need_full_rebuild {
            return match self.rebuild_full_frame(summary_title) {
                Ok(frame) => PatchApplyResult::Frame(frame),
                Err(_) => PatchApplyResult::NeedsResync,
            };
        }

        let changed_entries: Vec<Value> = changed_ids
            .iter()
            .filter_map(|id| self.by_id.get(id).cloned())
            .collect();

        if changed_entries.is_empty() && !session_changed {
            return PatchApplyResult::NoChange;
        }

        let proj_running = self.projection_running();
        match self.projection.apply(changed_entries, proj_running) {
            Ok(Some(frame)) => {
                let enriched = self.enrich_frame(frame, summary_title);
                PatchApplyResult::Frame(enriched)
            }
            Ok(None) => {
                if let Some(meta_frame) = self.maybe_emit_meta_only_frame(summary_title) {
                    PatchApplyResult::Frame(meta_frame)
                } else {
                    PatchApplyResult::NoChange
                }
            }
            Err(_) => PatchApplyResult::NeedsResync,
        }
    }

    pub(super) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(super) fn epoch(&self) -> u32 {
        self.epoch
    }

    pub(super) fn older(&self) -> Option<u64> {
        self.older
    }

    pub(super) fn is_running(&self) -> bool {
        is_running_status(self.session_status())
    }

    pub(super) fn can_retry(&self) -> bool {
        matches!(self.session_status(), "failed" | "auth_required")
    }

    pub(super) fn can_read_context(&self, summary_origin: &str, summary_agent_id: &str) -> bool {
        let origin = self
            .session
            .get("origin")
            .and_then(Value::as_str)
            .unwrap_or(summary_origin);
        let agent_id = self
            .session
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or(summary_agent_id);
        let usage_pending = self
            .session
            .get("usage")
            .and_then(Value::as_object)
            .and_then(|u| u.get("pending"))
            .and_then(Value::as_bool)
            == Some(true);
        origin == "user"
            && is_agent_id(agent_id)
            && harness_of(agent_id) != "fake-agent"
            && self.session_status() == "ready"
            && !usage_pending
    }

    pub(super) fn can_steer_queue(&self) -> bool {
        if self.session_status() != "running" {
            return false;
        }
        if self.session.get("heldOutside").and_then(Value::as_bool) == Some(true) {
            return false;
        }
        if self
            .session
            .get("pendingProvider")
            .is_some_and(|v| !v.is_null())
        {
            return false;
        }
        let pending_model = self
            .session
            .get("config")
            .and_then(Value::as_array)
            .is_some_and(|cfg| {
                cfg.iter().any(|opt| {
                    opt.get("category").and_then(Value::as_str) == Some("model")
                        && opt.get("pending").is_some_and(|v| !v.is_null())
                })
            });
        !pending_model
    }

    pub(super) fn visible_user_prompt_prefixes(&self) -> HashSet<String> {
        let mut prompts = HashSet::new();
        for id in &self.order {
            let Some(entry) = self.by_id.get(id).and_then(Value::as_object) else {
                continue;
            };
            if entry.get("kind").and_then(Value::as_str) != Some("user") {
                continue;
            }
            if entry.get("approval").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(parts) = entry.get("content").and_then(Value::as_array) {
                let text = extract_user_text(parts);
                if !text.is_empty() {
                    let prefix = prompt_prefix(&text);
                    if !prefix.is_empty() {
                        prompts.insert(prefix);
                    }
                }
            }
        }
        prompts
    }

    pub(super) fn choose(
        &self,
        entry_id: &str,
        request_id: &str,
        choice: &Map<String, Value>,
        binding: Option<&str>,
        note: Option<&str>,
    ) -> Result<Value, &'static str> {
        let entry = self.by_id.get(entry_id).ok_or("permission_not_pending")?;
        if entry["kind"] != "tool"
            || !entry["permission"].is_object()
            || !entry["permissionResult"].is_null()
        {
            return Err("permission_not_pending");
        }
        let b = binding
            .filter(|s| is_sha256_hex(s))
            .ok_or("permission_request_mismatch")?;
        if entry["permission"]["requestId"] != request_id
            || self
                .by_id
                .values()
                .filter(|v| v["kind"] == "tool" && v["permission"]["requestId"] == request_id)
                .count()
                != 1
        {
            return Err("permission_request_mismatch");
        }
        if self.answered_permissions.contains_key(request_id) {
            return Err("permission_already_answered");
        }
        if permissions::structured(entry) {
            let card = self
                .painted_forms
                .get(entry_id)
                .ok_or("permission_unsupported")?;
            return permissions::response(&self.session_id, entry, card, choice);
        }
        if choice.contains_key("answers") || choice.contains_key("fields") {
            return Err("permission_unsupported");
        }
        let option = choice
            .get("option")
            .and_then(Value::as_str)
            .ok_or("permission_option_missing")?;
        if !self.projection.permits(entry_id, request_id, b, option) {
            return Err("permission_request_mismatch");
        }
        let picked = entry["permission"]["options"]
            .as_array()
            .and_then(|opts| opts.iter().find(|o| o["id"] == option))
            .ok_or("permission_option_missing")?;
        let mut params =
            json!({"sessionId":self.session_id,"requestId":request_id,"optionId":option});
        if let Some(note) = note {
            if picked["note"] != true || note.trim().is_empty() {
                return Err("invalid_permission_note");
            }
            params["note"] = json!(note.trim());
        }
        Ok(params)
    }

    pub(super) fn mark_permission_answered(&mut self, request_id: &str, entry_id: &str) {
        self.answered_permissions
            .insert(request_id.to_owned(), entry_id.to_owned());
    }

    pub(super) fn unmark_permission_answered(&mut self, request_id: &str) {
        self.answered_permissions.remove(request_id);
    }

    fn session_status(&self) -> &str {
        self.session
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("ready")
    }

    fn has_pending_permission(&self) -> bool {
        self.order.iter().any(|id| {
            self.by_id
                .get(id)
                .and_then(Value::as_object)
                .is_some_and(|obj| {
                    obj.get("kind").and_then(Value::as_str) == Some("tool")
                        && obj.get("permission").is_some_and(|v| !v.is_null())
                        && obj.get("permissionResult").is_none_or(Value::is_null)
                })
        })
    }

    fn projection_running(&self) -> bool {
        self.is_running() || self.has_pending_permission()
    }

    fn prune_answered_permissions(&mut self) {
        self.answered_permissions.retain(|req_id, entry_id| {
            self.by_id
                .get(entry_id)
                .and_then(Value::as_object)
                .is_some_and(|obj| {
                    obj.get("kind").and_then(Value::as_str) == Some("tool")
                        && obj
                            .get("permission")
                            .and_then(|p| p.get("requestId"))
                            .and_then(Value::as_str)
                            == Some(req_id.as_str())
                })
        });
    }

    fn rebuild_full_frame(&mut self, summary_title: Option<&str>) -> Result<Value, &'static str> {
        self.painted_forms.clear();
        self.projection = Projection::new(
            &self.session_id,
            self.row_id,
            self.epoch,
            0,
            self.older.is_some(),
        );
        let all_entries: Vec<Value> = self
            .order
            .iter()
            .filter_map(|id| self.by_id.get(id).cloned())
            .collect();
        let proj_running = self.projection_running();
        let frame = match self.projection.apply(all_entries, proj_running)? {
            Some(f) => f,
            None => json!({
                "v": 1,
                "op": "thread",
                "id": self.row_id,
                "epoch": self.epoch,
                "from": 0,
                "messages": [],
                "info": { "status": self.session_status() },
                "running": self.is_running(),
                "more": self.older.is_some(),
                "queue": [],
                "paused": false,
            }),
        };
        Ok(self.enrich_frame(frame, summary_title))
    }

    fn build_meta_bundle(
        &self,
        summary_title: Option<&str>,
        fallback_status: &str,
    ) -> (Value, bool, bool, Vec<Value>, bool, Vec<Value>) {
        let status = self
            .session
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or(fallback_status);
        let info = build_display_info(&self.session, summary_title, status);
        let running = is_running_status(status);
        let more = self.older.is_some();
        let queue = map_session_queue(&self.session);
        let paused = self
            .session
            .get("queuePaused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let pending_inter = map_pending_inter_session(&self.session);
        (info, running, more, queue, paused, pending_inter)
    }

    fn enrich_frame(&mut self, mut frame: Value, summary_title: Option<&str>) -> Value {
        if let Some(messages) = frame["messages"].as_array_mut() {
            for row in messages
                .iter_mut()
                .filter(|row| row["kind"] == "permission")
            {
                if let Some(id) = row["entry"].as_str()
                    && let Some(entry) = self.by_id.get(id)
                    && let Some(card) = permissions::project(&self.session_id, entry, row)
                {
                    self.painted_forms.insert(id.to_owned(), card.clone());
                    *row = card;
                }
            }
        }
        let fallback_status = frame
            .get("info")
            .and_then(|i| i.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("ready")
            .to_owned();
        let (info, running, more, queue, paused, pending_inter) =
            self.build_meta_bundle(summary_title, &fallback_status);

        if let Some(obj) = frame.as_object_mut() {
            let from = json_u64_opt(obj.get("from")).unwrap_or(0) as usize;
            let msg_len = obj
                .get("messages")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            self.last_painted_len = from.saturating_add(msg_len);

            obj.insert("info".to_owned(), info.clone());
            obj.insert("running".to_owned(), Value::Bool(running));
            obj.insert("more".to_owned(), Value::Bool(more));
            obj.insert("queue".to_owned(), Value::Array(queue.clone()));
            obj.insert("paused".to_owned(), Value::Bool(paused));
            if !pending_inter.is_empty() || self.had_pending_inter_session {
                obj.insert(
                    "pendingInterSession".to_owned(),
                    Value::Array(pending_inter.clone()),
                );
            }
            self.had_pending_inter_session = !pending_inter.is_empty();
        }

        self.last_meta = Some(json!({
            "info": info,
            "running": running,
            "more": more,
            "queue": queue,
            "paused": paused,
            "pendingInterSession": pending_inter,
        }));
        frame
    }

    fn maybe_emit_meta_only_frame(&mut self, summary_title: Option<&str>) -> Option<Value> {
        let status = self.session_status().to_owned();
        let (info, running, more, queue, paused, pending_inter) =
            self.build_meta_bundle(summary_title, &status);
        let next_meta = json!({
            "info": info,
            "running": running,
            "more": more,
            "queue": queue,
            "paused": paused,
            "pendingInterSession": pending_inter,
        });
        if self.last_meta.as_ref() == Some(&next_meta) {
            return None;
        }
        let mut obj = Map::new();
        obj.insert("v".to_owned(), Value::from(1));
        obj.insert("op".to_owned(), Value::String("thread".to_owned()));
        obj.insert("id".to_owned(), Value::from(self.row_id));
        obj.insert("epoch".to_owned(), Value::from(self.epoch));
        obj.insert("from".to_owned(), Value::from(self.last_painted_len));
        obj.insert("messages".to_owned(), Value::Array(Vec::new()));
        obj.insert("info".to_owned(), next_meta["info"].clone());
        obj.insert("running".to_owned(), Value::Bool(running));
        obj.insert("more".to_owned(), Value::Bool(more));
        obj.insert("queue".to_owned(), next_meta["queue"].clone());
        obj.insert("paused".to_owned(), Value::Bool(paused));
        let has_inter = next_meta["pendingInterSession"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        if has_inter || self.had_pending_inter_session {
            obj.insert(
                "pendingInterSession".to_owned(),
                next_meta["pendingInterSession"].clone(),
            );
        }
        self.had_pending_inter_session = has_inter;
        self.last_meta = Some(next_meta);
        Some(Value::Object(obj))
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_running_status(status: &str) -> bool {
    matches!(status, "running" | "awaiting_permission")
}

fn normalize_entry(raw: &Value) -> Option<(String, Value)> {
    let id = raw.get("id")?.as_str()?;
    parse_entry_id_str(id).ok()?;
    let kind = raw.get("kind")?.as_str()?;
    let mut obj = raw.as_object()?.clone();
    match kind {
        "tool" => {
            if obj.get("toolKind").and_then(Value::as_str).is_none() {
                obj.insert("toolKind".to_owned(), Value::String("other".to_owned()));
            }
            if obj.get("title").and_then(Value::as_str).is_none() {
                obj.insert("title".to_owned(), Value::String(String::new()));
            }
            if obj.get("status").and_then(Value::as_str).is_none() {
                obj.insert("status".to_owned(), Value::String("pending".to_owned()));
            }
            if !obj.contains_key("content") {
                obj.insert("content".to_owned(), Value::Array(Vec::new()));
            }
            if !obj.contains_key("locations") {
                obj.insert("locations".to_owned(), Value::Array(Vec::new()));
            }
        }
        "agent" | "thought" => {
            if obj.get("markdown").and_then(Value::as_str).is_none() {
                obj.insert("markdown".to_owned(), Value::String(String::new()));
            }
        }
        "compaction" => {
            if obj.get("status").and_then(Value::as_str).is_none() {
                obj.insert("status".to_owned(), Value::String("in_progress".to_owned()));
            }
        }
        _ => {}
    }
    Some((id.to_owned(), Value::Object(obj)))
}

fn append_entry_text(entry: &mut Value, delta: &str) -> bool {
    if delta.is_empty() {
        return false;
    }
    let Some(obj) = entry.as_object_mut() else {
        return false;
    };
    let field = match obj.get("kind").and_then(Value::as_str) {
        Some("agent" | "thought") => "markdown",
        Some("compaction") => "summary",
        _ => return false,
    };
    match obj.get_mut(field) {
        Some(Value::String(s)) => {
            s.push_str(delta);
            true
        }
        _ => {
            obj.insert(field.to_owned(), Value::String(delta.to_owned()));
            true
        }
    }
}

fn unwrap_fenced_output(markdown: &str) -> &str {
    let bytes = markdown.as_bytes();
    let mut fence_len = 0usize;
    while fence_len < bytes.len() && bytes[fence_len] == b'`' {
        fence_len += 1;
    }
    if fence_len < 3 || bytes.get(fence_len) != Some(&b'\n') {
        return markdown;
    }
    let open_len = fence_len + 1;
    let fence = &markdown[..fence_len];
    let suffix_len = 1 + fence_len;
    if markdown.len() < open_len + suffix_len {
        return markdown;
    }
    let tail = &markdown[markdown.len() - suffix_len..];
    if tail.as_bytes().first() == Some(&b'\n') && &tail[1..] == fence {
        &markdown[open_len..markdown.len() - suffix_len]
    } else {
        markdown
    }
}

fn cut_tool_output(text: &str) -> String {
    if text.len() <= TOOL_OUTPUT_LIMIT {
        return text.to_owned();
    }
    let mut start = text.len() - TOOL_OUTPUT_LIMIT;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…\n{}", &text[start..])
}

fn fence_tool_output(text: &str) -> String {
    let mut longest = 2usize;
    if text.contains("```") {
        for line in text.split('\n') {
            let trimmed = line.trim_start_matches(|c: char| c.is_whitespace());
            let run = trimmed.bytes().take_while(|&b| b == b'`').count();
            if run >= 3 && run > longest {
                longest = run;
            }
        }
    }
    let fence = "`".repeat(longest + 1);
    let body = text.strip_suffix('\n').unwrap_or(text);
    format!("{fence}\n{body}\n{fence}")
}

fn append_tool_output(entry: &mut Value, delta: &str) -> bool {
    if delta.is_empty() {
        return false;
    }
    let Some(obj) = entry.as_object_mut() else {
        return false;
    };
    if obj.get("kind").and_then(Value::as_str) != Some("tool") {
        return false;
    }
    let content = obj
        .entry("content".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(arr) = content.as_array_mut() else {
        return false;
    };

    let replace = arr
        .last()
        .and_then(Value::as_object)
        .is_some_and(|last| last.get("type").and_then(Value::as_str) == Some("markdown"));

    let mut combined = if replace && delta.len() <= TOOL_OUTPUT_LIMIT {
        let last = arr.last().and_then(Value::as_object);
        let md = last
            .and_then(|l| l.get("markdown"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let trailing = last
            .and_then(|l| l.get("trailingNewline"))
            .and_then(Value::as_bool)
            == Some(true);
        let mut s = unwrap_fenced_output(md).to_owned();
        if trailing {
            s.push('\n');
        }
        s
    } else {
        String::new()
    };
    combined.push_str(delta);

    let cut = cut_tool_output(&combined);
    let fenced = fence_tool_output(&cut);
    let mut item = Map::new();
    item.insert("type".to_owned(), Value::String("markdown".to_owned()));
    item.insert("markdown".to_owned(), Value::String(fenced));
    if delta.ends_with('\n') {
        item.insert("trailingNewline".to_owned(), Value::Bool(true));
    }
    if replace {
        arr.pop();
    }
    arr.push(Value::Object(item));
    true
}

fn apply_entry_update(entry: &mut Value, changes: &Map<String, Value>) -> bool {
    let Some(obj) = entry.as_object_mut() else {
        return false;
    };
    let is_tool = obj.get("kind").and_then(Value::as_str) == Some("tool");
    let mut mutated = false;
    for (k, v) in changes {
        if matches!(k.as_str(), "id" | "kind") {
            continue;
        }
        obj.insert(k.clone(), v.clone());
        mutated = true;
    }
    if is_tool && changes.get("rawInput").is_some_and(|v| !v.is_null()) {
        obj.remove("rawInputDigest");
    }
    mutated
}

fn extract_user_text(content: &[Value]) -> String {
    content
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            (obj.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| obj.get("text").and_then(Value::as_str))
                .flatten()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn selected_config_name(session: &Map<String, Value>, category: &str) -> Option<String> {
    let config = session.get("config")?.as_array()?;
    let opt = config.iter().find_map(|item| {
        let obj = item.as_object()?;
        (obj.get("category").and_then(Value::as_str) == Some(category)
            && obj.get("type").and_then(Value::as_str) == Some("select"))
        .then_some(obj)
    })?;
    let val = opt.get("value")?.as_str()?;
    opt.get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| {
            choices.iter().find_map(|c| {
                let co = c.as_object()?;
                (co.get("value").and_then(Value::as_str) == Some(val))
                    .then(|| co.get("name").and_then(Value::as_str))
                    .flatten()
                    .map(str::to_owned)
            })
        })
}

fn mode_look_for(mode_val: &str, agent_id: &str) -> Option<&'static str> {
    if FULL_ACCESS_MODES.contains(&mode_val) {
        return Some("full");
    }
    match mode_val {
        "plan" | "plan-mode" => Some("plan"),
        "acceptEdits" | "accept-edits" | "auto-edit" => Some("edits"),
        "auto" | "auto-approve" => Some("auto"),
        _ if agent_id == "codex" && mode_val == "workspace-write" => Some("edits"),
        _ => Some("asks"),
    }
}

fn build_display_info(
    session: &Map<String, Value>,
    summary_title: Option<&str>,
    status: &str,
) -> Value {
    let mut info = Map::new();
    info.insert("status".to_owned(), Value::String(status.to_owned()));
    if let Some(title) = session
        .get("title")
        .and_then(Value::as_str)
        .or(summary_title)
    {
        info.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    if let Some(ts) = json_i64_opt(session.get("createdAt")) {
        info.insert("createdAt".to_owned(), Value::from(ts));
    }
    if let Some(ts) = json_i64_opt(session.get("updatedAt")) {
        info.insert("updatedAt".to_owned(), Value::from(ts));
    }
    if let Some(ts) = json_i64_opt(session.get("turnStartedAt")) {
        info.insert("turnStartedAt".to_owned(), Value::from(ts));
    }
    if let Some(thinking) = json_u64_opt(session.get("thinkingTokens")).filter(|&n| n > 0) {
        info.insert("thinkingTokens".to_owned(), Value::from(thinking));
    }
    if let Some(sug) = session
        .get("suggestion")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        info.insert("suggestion".to_owned(), Value::String(sug.to_owned()));
    }
    if let Some(model) = selected_config_name(session, "model") {
        info.insert("model".to_owned(), Value::String(model));
    }
    if let Some(effort) = selected_config_name(session, "thought_level") {
        info.insert("effort".to_owned(), Value::String(effort));
    }
    let agent_id = session.get("agentId").and_then(Value::as_str).unwrap_or("");
    if let Some(mode_opt) = session
        .get("config")
        .and_then(Value::as_array)
        .and_then(|cfg| {
            cfg.iter().find_map(|item| {
                let obj = item.as_object()?;
                (obj.get("category").and_then(Value::as_str) == Some("mode")
                    && obj.get("type").and_then(Value::as_str) == Some("select"))
                .then_some(obj)
            })
        })
    {
        if let Some(mode_val) = mode_opt.get("value").and_then(Value::as_str) {
            let full = FULL_ACCESS_MODES.contains(&mode_val);
            info.insert("fullAccess".to_owned(), Value::Bool(full));
            if let Some(look) = mode_look_for(mode_val, agent_id) {
                info.insert("modeLook".to_owned(), Value::String(look.to_owned()));
            }
            if let Some(label) = selected_config_name(session, "mode") {
                info.insert("mode".to_owned(), Value::String(label));
            }
        }
    }
    if let Some(collab) = session
        .get("config")
        .and_then(Value::as_array)
        .and_then(|cfg| {
            cfg.iter().find_map(|item| {
                let obj = item.as_object()?;
                (obj.get("id").and_then(Value::as_str) == Some("collaboration_mode"))
                    .then(|| obj.get("value").and_then(Value::as_str))
                    .flatten()
            })
        })
        .filter(|v| matches!(*v, "default" | "plan"))
    {
        info.insert("collaboration".to_owned(), Value::String(collab.to_owned()));
    }

    if let Some(usage) = session.get("usage").and_then(Value::as_object) {
        let pending = usage.get("pending").and_then(Value::as_bool) == Some(true);
        if !pending
            && let (Some(used), Some(size)) = (
                json_u64_opt(usage.get("used")),
                json_u64_opt(usage.get("size")).filter(|&s| s > 0),
            )
        {
            let pct = ((used.saturating_mul(100) + size / 2) / size).min(100);
            info.insert("contextPercent".to_owned(), Value::from(pct));
            info.insert("contextUsed".to_owned(), Value::from(used));
            info.insert("contextSize".to_owned(), Value::from(size));
        }
        if let Some(projected_usage) = project_session_usage(usage, session.get("lastRequest")) {
            info.insert("usage".to_owned(), projected_usage);
        }
    }

    if let Some(ctx) = session.get("context").and_then(project_context_report) {
        info.insert("context".to_owned(), ctx);
    }

    if session.get("origin").and_then(Value::as_str) == Some("subagent")
        && session
            .get("subagent")
            .and_then(|s| s.get("canCancel"))
            .and_then(Value::as_bool)
            == Some(true)
    {
        info.insert("subagentCanCancel".to_owned(), Value::Bool(true));
    }

    if session
        .get("commands")
        .and_then(Value::as_array)
        .is_some_and(|cmds| {
            cmds.iter().any(|c| {
                c.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.trim().eq_ignore_ascii_case("swarm"))
            })
        })
    {
        info.insert("swarmSupported".to_owned(), Value::Bool(true));
    }

    Value::Object(info)
}

fn project_context_report(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let loading = obj.get("loading").and_then(Value::as_bool).unwrap_or(false);
    let error = obj
        .get("error")
        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
    let stale = obj.get("stale").and_then(Value::as_bool).unwrap_or(false);
    let mut categories = Vec::new();
    let raw_cats = obj
        .get("categories")
        .or_else(|| obj.get("breakdown").and_then(|b| b.get("categories")))
        .and_then(Value::as_array);
    if let Some(arr) = raw_cats {
        for cat in arr {
            let Some(co) = cat.as_object() else {
                continue;
            };
            let Some(name) = co.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(tokens) = json_u64_opt(co.get("tokens")) else {
                continue;
            };
            let share = co
                .get("share")
                .and_then(Value::as_f64)
                .filter(|s| s.is_finite() && *s >= 0.0);
            let mut items = Vec::new();
            if let Some(raw_items) = co.get("items").and_then(Value::as_array) {
                for item in raw_items {
                    let Some(io) = item.as_object() else {
                        continue;
                    };
                    let Some(iname) = io.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let itokens = match io.get("tokens") {
                        Some(Value::String(s)) => s.clone(),
                        Some(v) => json_u64_opt(Some(v))
                            .map(|n| n.to_string())
                            .unwrap_or_default(),
                        None => String::new(),
                    };
                    let detail = io
                        .get("detail")
                        .and_then(Value::as_str)
                        .map(|d| sanitize_host_text(d, ""));
                    items.push(json!({
                        "name": sanitize_host_text(iname, ""),
                        "detail": detail,
                        "tokens": itokens,
                    }));
                }
            }
            categories.push(json!({
                "name": sanitize_host_text(name, ""),
                "tokens": tokens,
                "share": share,
                "items": items,
            }));
        }
    }
    Some(json!({
        "stale": stale,
        "loading": loading,
        "error": error,
        "categories": categories,
    }))
}

fn project_session_usage(
    usage: &Map<String, Value>,
    last_request: Option<&Value>,
) -> Option<Value> {
    let tokens = usage
        .get("tokens")
        .and_then(Value::as_object)
        .and_then(|t| {
            let total = json_u64_opt(t.get("total"))?;
            let input = json_u64_opt(t.get("input"))?;
            let output = json_u64_opt(t.get("output"))?;
            Some(json!({
                "total": total,
                "input": input,
                "output": output,
                "thought": json_u64_opt(t.get("thought")),
                "cacheRead": json_u64_opt(t.get("cacheRead")),
                "cacheWrite": json_u64_opt(t.get("cacheWrite")),
            }))
        });
    let cost = usage.get("cost").and_then(Value::as_object).and_then(|c| {
        let amount = c
            .get("amount")
            .and_then(Value::as_f64)
            .filter(|a| a.is_finite() && *a >= 0.0)?;
        let currency = c.get("currency").and_then(Value::as_str)?;
        Some(json!({
            "amount": amount,
            "currency": sanitize_host_text(currency, "USD"),
            "estimated": c.get("estimated").and_then(Value::as_bool).unwrap_or(false),
            "partial": c.get("partial").and_then(Value::as_bool).unwrap_or(false),
        }))
    });
    let last_req = last_request.and_then(Value::as_object).and_then(|lr| {
        let at = json_i64_opt(lr.get("at"))?;
        Some(json!({
            "at": at,
            "input": json_u64_opt(lr.get("input")),
            "output": json_u64_opt(lr.get("output")),
            "cacheRead": json_u64_opt(lr.get("cacheRead")),
            "cacheWrite": json_u64_opt(lr.get("cacheWrite")),
            "ms": json_u64_opt(lr.get("ms")),
        }))
    });
    if tokens.is_none() && cost.is_none() && last_req.is_none() {
        return None;
    }
    Some(json!({
        "tokens": tokens,
        "cost": cost,
        "lastRequest": last_req,
    }))
}

fn map_session_queue(session: &Map<String, Value>) -> Vec<Value> {
    let Some(queue) = session.get("queue").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::with_capacity(queue.len());
    for raw in queue {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        if obj.get("approval").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(entry_id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let content = obj
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let text = {
            let t = extract_user_text(content);
            if !t.is_empty() {
                t
            } else {
                obj.get("comments")
                    .and_then(|c| c.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            }
        };
        let editable = obj.get("from").is_none_or(Value::is_null)
            && obj.get("device").is_none_or(Value::is_null)
            && obj.get("channel").is_none_or(Value::is_null)
            && obj.get("kettu").and_then(Value::as_bool) != Some(true)
            && obj.get("comments").is_none_or(Value::is_null)
            && content.len() == 1
            && content[0].get("type").and_then(Value::as_str) == Some("text")
            && !text.is_empty()
            && utf16_len(&text) <= MAX_EDITABLE_QUEUE_CHARS;
        let mut mapped = Map::new();
        mapped.insert("entry".to_owned(), Value::String(entry_id.to_owned()));
        mapped.insert("text".to_owned(), Value::String(text));
        if editable {
            mapped.insert("editable".to_owned(), Value::Bool(true));
        }
        items.push(Value::Object(mapped));
    }
    items
}

fn clean_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    collapsed.chars().take(max_chars).collect()
}

fn map_pending_inter_session(session: &Map<String, Value>) -> Vec<Value> {
    let Some(tasks) = session.get("pendingInterSession").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in tasks.iter().take(MAX_WIRE_INTER_SESSION_TASKS) {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let order = json_u64_opt(obj.get("order"))
            .filter(|&n| n > 0)
            .unwrap_or((out.len() + 1) as u64);
        let enqueued_at = json_i64_opt(obj.get("enqueuedAt")).unwrap_or(0);
        let source_label = obj
            .get("sourceLabel")
            .and_then(Value::as_str)
            .map(|s| clean_single_line(s, MAX_INTER_SESSION_LABEL_CHARS))
            .filter(|s| !s.is_empty());
        let source_host_name = obj
            .get("sourceHostName")
            .and_then(Value::as_str)
            .map(|s| clean_single_line(s, MAX_INTER_SESSION_LABEL_CHARS))
            .filter(|s| !s.is_empty());
        let summary = obj
            .get("summary")
            .and_then(Value::as_str)
            .map(|s| clean_single_line(s, MAX_INTER_SESSION_TEXT_CHARS))
            .unwrap_or_default();
        let mut item = Map::new();
        item.insert(
            "id".to_owned(),
            Value::String(id.chars().take(MAX_ENTRY_ID_CHARS).collect()),
        );
        item.insert("order".to_owned(), Value::from(order));
        item.insert("summary".to_owned(), Value::String(summary));
        item.insert("enqueuedAt".to_owned(), Value::from(enqueued_at));
        item.insert(
            "sourceLabel".to_owned(),
            source_label.map_or(Value::Null, Value::String),
        );
        if let Some(shn) = source_host_name {
            item.insert("sourceHostName".to_owned(), Value::String(shn));
        }
        out.push(Value::Object(item));
    }
    out
}

pub(super) fn parse_choose_note(value: Option<&Value>) -> Result<Option<String>, &'static str> {
    match value {
        None => Ok(None),
        Some(Value::String(s)) => {
            if utf16_len(s) > MAX_PERMISSION_NOTE_CHARS || s.contains('\0') {
                return Err("invalid_permission_note");
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(INVALID_REQUEST),
    }
}
