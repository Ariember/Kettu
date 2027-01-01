//! Streaming GPUI thread projection for broker-native interactive turns.
//!
//! Projects changed shared `ThreadEntry` objects from a live turn into version 1
//! GPUI `op: "thread"` frames, using incremental `append` deltas for streaming
//! assistant and thinking text and `history.rs` helpers for settled entries.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{
    MAX_SESSION_INDEX, MAX_WIRE_FRAME_BYTES, WIRE_VERSION, format_locations,
    format_permission_detail, format_tool_body, format_tool_output, hex_lower,
    json_safe_nonneg_i64, map_thread_entries, mcp_display, message_anchor, parse_entry_id,
    project_drawing, project_tool_images, project_turn_end, relative_display_path_null_project,
    review, trim_js,
};

const ERR_INVALID: &str = "invalid_request";
const ERR_SNAPSHOT: &str = "snapshot_failed";

/// Incremental GPUI thread frame projector for one native turn.
pub struct Projection {
    session: String,
    id: usize,
    epoch: u32,
    base: usize,
    more: bool,
    model: Option<String>,
    effort: Option<String>,
    task_plan: Option<Value>,
    queue: Vec<Value>,
    index_by_id: HashMap<String, usize>,
    entries: Vec<EntrySlot>,
    painted: Vec<usize>,
    has_turn_end: bool,
    last_running: Option<bool>,
    last_status: Option<&'static str>,
}

struct EntrySlot {
    id: String,
    anchor: String,
    state: EntryState,
    painted_row: Option<usize>,
}

enum EntryState {
    User {
        wire: Option<Value>,
        steered: bool,
        resets_turn: bool,
        turn_end: Option<Value>,
    },
    Agent {
        text: String,
        at: Option<i64>,
        streaming: bool,
        turn_end: Option<Value>,
    },
    Thought {
        text: String,
    },
    Tool {
        open_raw: Option<Value>,
        wire: Value,
        pending_permission: bool,
    },
    Notice {
        wire: Option<Value>,
        background_ended: bool,
        terminal_status: Option<&'static str>,
    },
    Compaction {
        summary: String,
        status: String,
    },
    TurnEnd {
        wire_end: Option<Value>,
    },
    Other {
        wire: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppendKind {
    Assistant,
    Thinking,
}

impl AppendKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::Thinking => "thinking",
        }
    }
}

enum SlotDiff {
    Changed,
    SuffixAppend {
        kind: AppendKind,
        base_bytes: usize,
        delta: String,
    },
}

struct ParsedUpdate {
    id: String,
    anchor: String,
    state: EntryState,
}

pub(crate) fn task_plan(entry: &Value) -> Result<Value, &'static str> {
    super::plan::project_task_plan(
        entry.as_object().ok_or(ERR_INVALID)?,
        true,
        &[],
        &HashMap::new(),
        None,
    )
}

impl Projection {
    pub fn set_queue(&mut self, queue: &[Value], from: usize) -> Result<Value, &'static str> {
        self.queue = super::metadata::map_session_queue(queue)?.0;
        self.build_frame(from, Vec::new(), None, self.compute_status(true), true)
    }

    pub fn set_task_plan(&mut self, plan: Value, from: usize) -> Result<Value, &'static str> {
        self.task_plan = Some(plan);
        self.build_frame(from, Vec::new(), None, self.compute_status(true), true)
    }

    pub fn new(session: &str, id: usize, epoch: u32, base: usize, more: bool) -> Self {
        Self {
            session: session.to_owned(),
            id,
            epoch,
            base,
            more,
            model: None,
            effort: None,
            task_plan: None,
            queue: Vec::new(),
            index_by_id: HashMap::new(),
            entries: Vec::new(),
            painted: Vec::new(),
            has_turn_end: false,
            last_running: None,
            last_status: None,
        }
    }

    pub fn set_model(&mut self, model: Option<&str>, effort: Option<&str>) {
        if self.model.as_deref() != model {
            self.model = model.map(str::to_owned);
        }
        if self.effort.as_deref() != effort {
            self.effort = effort.map(str::to_owned);
        }
    }

    /// Applies changed full shared `ThreadEntry` objects from the turn and returns
    /// the next version 1 GPUI `op: "thread"` frame, or `Ok(None)` when nothing changed.
    pub fn apply(
        &mut self,
        entries: Vec<Value>,
        running: bool,
    ) -> Result<Option<Value>, &'static str> {
        if self.id > MAX_SESSION_INDEX || self.epoch == 0 || parse_entry_id(&self.session).is_none()
        {
            return Err(ERR_INVALID);
        }

        let mut updates = self.parse_batch(entries, running)?;

        // Fast path: single-entry streaming suffix append without cloning prior entries or text.
        if running && !self.has_turn_end && updates.len() == 1 {
            if let Some(frame) = self.try_fast_append(&mut updates)? {
                return Ok(Some(frame));
            }
        }

        // Pre-validate index bounds and stop-time tool settlements before mutating state.
        let max_slots = self
            .entries
            .len()
            .checked_add(updates.len())
            .ok_or(ERR_INVALID)?;
        self.base.checked_add(max_slots).ok_or(ERR_INVALID)?;

        let mut settled_tools: Vec<(usize, Value)> = Vec::new();
        if !running {
            let incoming_ids: HashSet<&str> = updates.iter().map(|u| u.id.as_str()).collect();
            for (slot_idx, slot) in self.entries.iter().enumerate() {
                if incoming_ids.contains(slot.id.as_str()) {
                    continue;
                }
                if let EntryState::Tool {
                    open_raw: Some(raw),
                    ..
                } = &slot.state
                {
                    let wire = project_via_history(&self.session, raw)?.ok_or(ERR_INVALID)?;
                    settled_tools.push((slot_idx, wire));
                }
            }
        }

        let mut diffs: HashMap<usize, SlotDiff> = HashMap::new();

        for update in updates {
            if let Some(&slot_idx) = self.index_by_id.get(&update.id) {
                self.apply_existing_update(slot_idx, update.state, running, &mut diffs);
            } else {
                let slot_idx = self.entries.len();
                if matches!(update.state, EntryState::TurnEnd { .. }) {
                    self.has_turn_end = true;
                }
                self.index_by_id.insert(update.id.clone(), slot_idx);
                self.entries.push(EntrySlot {
                    id: update.id,
                    anchor: update.anchor,
                    state: update.state,
                    painted_row: None,
                });
                diffs.insert(slot_idx, SlotDiff::Changed);
            }
        }

        if !running {
            for (slot_idx, wire) in settled_tools {
                if let EntryState::Tool {
                    open_raw,
                    wire: prev_wire,
                    pending_permission,
                } = &mut self.entries[slot_idx].state
                {
                    *open_raw = None;
                    *pending_permission = false;
                    if *prev_wire != wire {
                        *prev_wire = wire;
                        diffs.insert(slot_idx, SlotDiff::Changed);
                    }
                }
            }
            for (slot_idx, slot) in self.entries.iter_mut().enumerate() {
                match &mut slot.state {
                    EntryState::Agent {
                        text, streaming, ..
                    } if *streaming => {
                        *streaming = false;
                        if text.is_empty() && slot.painted_row.is_some() {
                            diffs.insert(slot_idx, SlotDiff::Changed);
                        }
                    }
                    EntryState::Compaction { status, .. } if status == "in_progress" => {
                        *status = "cancelled".to_owned();
                        diffs.insert(slot_idx, SlotDiff::Changed);
                    }
                    _ => {}
                }
            }
        }

        if self.has_turn_end {
            self.reconcile_turn_ends(&mut diffs);
        }

        let next_rows: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| slot.state.is_visible(running).then_some(idx))
            .collect();

        let status = self.compute_status(running);
        let old_len = self.painted.len();
        let new_len = next_rows.len();
        let limit = old_len.min(new_len);

        let mut common = 0usize;
        while common < limit
            && self.painted[common] == next_rows[common]
            && !diffs.contains_key(&next_rows[common])
        {
            common += 1;
        }

        if common == old_len && common == new_len {
            if self.last_running == Some(running) && self.last_status == Some(status) {
                return Ok(None);
            }
            let from = self.base.checked_add(new_len).ok_or(ERR_INVALID)?;
            let frame = self.build_frame(from, Vec::new(), None, status, running)?;
            self.last_running = Some(running);
            self.last_status = Some(status);
            return Ok(Some(frame));
        }

        let frame = if common < limit && self.painted[common] == next_rows[common] {
            if let Some(SlotDiff::SuffixAppend {
                kind,
                base_bytes,
                delta,
            }) = diffs.remove(&next_rows[common])
            {
                let mut tail_from = common + 1;
                while tail_from < limit
                    && self.painted[tail_from] == next_rows[tail_from]
                    && !diffs.contains_key(&next_rows[tail_from])
                {
                    tail_from += 1;
                }
                let messages = self.materialize_rows(&next_rows[tail_from..]);
                let append = json!({
                    "index": self.base.checked_add(common).ok_or(ERR_INVALID)?,
                    "kind": kind.as_str(),
                    "anchor": self.entries[next_rows[common]].anchor,
                    "baseBytes": base_bytes,
                    "text": delta,
                });
                let from = self.base.checked_add(tail_from).ok_or(ERR_INVALID)?;
                self.build_frame(from, messages, Some(append), status, running)?
            } else {
                let messages = self.materialize_rows(&next_rows[common..]);
                let from = self.base.checked_add(common).ok_or(ERR_INVALID)?;
                self.build_frame(from, messages, None, status, running)?
            }
        } else {
            let messages = self.materialize_rows(&next_rows[common..]);
            let from = self.base.checked_add(common).ok_or(ERR_INVALID)?;
            self.build_frame(from, messages, None, status, running)?
        };

        for &slot_idx in &self.painted {
            self.entries[slot_idx].painted_row = None;
        }
        for (row_idx, &slot_idx) in next_rows.iter().enumerate() {
            self.entries[slot_idx].painted_row = Some(row_idx);
        }
        self.painted = next_rows;
        self.last_running = Some(running);
        self.last_status = Some(status);

        Ok(Some(frame))
    }

    fn parse_batch(
        &self,
        entries: Vec<Value>,
        running: bool,
    ) -> Result<Vec<ParsedUpdate>, &'static str> {
        let mut updates: Vec<ParsedUpdate> = Vec::with_capacity(entries.len());
        let mut seen: HashMap<String, usize> = HashMap::new();

        for raw in entries {
            let parsed = self.parse_entry(raw, running)?;
            if let Some(&pos) = seen.get(&parsed.id) {
                updates[pos] = parsed;
            } else {
                let pos = updates.len();
                seen.insert(parsed.id.clone(), pos);
                updates.push(parsed);
            }
        }
        Ok(updates)
    }

    fn parse_entry(&self, raw: Value, running: bool) -> Result<ParsedUpdate, &'static str> {
        let Value::Object(mut obj) = raw else {
            return Err(ERR_INVALID);
        };
        let entry_id = obj
            .get("id")
            .and_then(Value::as_str)
            .and_then(parse_entry_id)
            .ok_or(ERR_INVALID)?
            .to_owned();
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID)?
            .to_owned();
        let anchor = message_anchor(&self.session, &entry_id);

        let state = match kind.as_str() {
            "agent" => {
                let Some(Value::String(raw_markdown)) = obj.remove("markdown") else {
                    return Err(ERR_INVALID);
                };
                let text = if raw_markdown.contains("<!--") {
                    review::strip_suggestion_marker(&raw_markdown)
                } else {
                    raw_markdown
                };
                let at = obj.get("at").and_then(json_safe_nonneg_i64);
                let streaming = obj.get("streaming") == Some(&Value::Bool(true));
                EntryState::Agent {
                    text,
                    at,
                    streaming,
                    turn_end: None,
                }
            }
            "thought" => {
                let Some(Value::String(text)) = obj.remove("markdown") else {
                    return Err(ERR_INVALID);
                };
                EntryState::Thought { text }
            }
            "user" => {
                let approval = obj.get("approval") == Some(&Value::Bool(true));
                let steered = obj.get("steered") == Some(&Value::Bool(true));
                let resets_turn = !approval && !steered;
                let has_handoff = obj
                    .get("from")
                    .and_then(Value::as_object)
                    .and_then(|f| f.get("handoff"))
                    .is_some_and(Value::is_object);
                let is_kettu = obj.get("kettu") == Some(&Value::Bool(true));
                if is_kettu && !has_handoff {
                    obj.remove("kettu");
                }
                let mut wire = project_via_history(&self.session, &Value::Object(obj))?;
                if is_kettu
                    && !has_handoff
                    && let Some(m) = wire.as_mut().and_then(Value::as_object_mut)
                    && m.get("kind").and_then(Value::as_str) == Some("user")
                {
                    m.insert("noEdit".to_owned(), Value::Bool(true));
                }
                EntryState::User {
                    wire,
                    steered,
                    resets_turn,
                    turn_end: None,
                }
            }
            "tool" => parse_tool_state(&self.session, &entry_id, &anchor, obj, running)?,
            "notice" => {
                let dismissed = obj.get("dismissed") == Some(&Value::Bool(true));
                let bg_ended = obj.get("backgroundEnded") == Some(&Value::Bool(true));
                let is_marker = obj.get("restarted") == Some(&Value::Bool(true))
                    || bg_ended
                    || obj.get("runsOn").is_some_and(|v| !v.is_null());
                let terminal_status = if dismissed || is_marker {
                    None
                } else {
                    let cause = obj.get("cause").and_then(Value::as_str);
                    let severity = obj.get("severity").and_then(Value::as_str);
                    let is_failure = matches!(
                        cause,
                        Some(
                            "turn_failed"
                                | "agent_stopped"
                                | "out_of_credit"
                                | "protocol_conversion_failed"
                        )
                    ) || (cause.is_none() && severity == Some("error"));
                    if is_failure {
                        let desc = obj.get("description").and_then(Value::as_str);
                        if desc == Some("auth_required") {
                            Some("auth_required")
                        } else {
                            Some("failed")
                        }
                    } else {
                        None
                    }
                };
                let wire = project_via_history(&self.session, &Value::Object(obj))?;
                EntryState::Notice {
                    wire,
                    background_ended: !dismissed && bg_ended,
                    terminal_status,
                }
            }
            "compaction" => {
                let raw_status = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "in_progress" | "completed" | "failed" | "cancelled"))
                    .ok_or(ERR_INVALID)?;
                let status = if !running && raw_status == "in_progress" {
                    "cancelled".to_owned()
                } else {
                    raw_status.to_owned()
                };
                let summary = match obj.remove("summary") {
                    Some(Value::String(s)) => s,
                    None | Some(Value::Null) => String::new(),
                    _ => return Err(ERR_INVALID),
                };
                EntryState::Compaction { summary, status }
            }
            "turn_end" => EntryState::TurnEnd {
                wire_end: project_turn_end(&obj),
            },
            "plan" | "session_message" | "subagent" | "session_started" => {
                EntryState::Other { wire: None }
            }
            _ => {
                let wire = project_via_history(&self.session, &Value::Object(obj))?;
                EntryState::Other { wire }
            }
        };

        Ok(ParsedUpdate {
            id: entry_id,
            anchor,
            state,
        })
    }

    fn try_fast_append(
        &mut self,
        updates: &mut Vec<ParsedUpdate>,
    ) -> Result<Option<Value>, &'static str> {
        let Some(&slot_idx) = self.index_by_id.get(&updates[0].id) else {
            return Ok(None);
        };
        let Some(row_idx) = self.entries[slot_idx].painted_row else {
            return Ok(None);
        };
        let (kind, base_bytes) = match (&self.entries[slot_idx].state, &updates[0].state) {
            (
                EntryState::Agent {
                    text: prev,
                    at: prev_at,
                    turn_end: None,
                    ..
                },
                EntryState::Agent {
                    text: next,
                    at: next_at,
                    ..
                },
            ) if prev_at == next_at
                && next.len() > prev.len()
                && next.starts_with(prev.as_str()) =>
            {
                (AppendKind::Assistant, prev.len())
            }
            (EntryState::Thought { text: prev }, EntryState::Thought { text: next })
                if next.len() > prev.len() && next.starts_with(prev.as_str()) =>
            {
                (AppendKind::Thinking, prev.len())
            }
            _ => return Ok(None),
        };

        let delta = match &updates[0].state {
            EntryState::Agent { text, .. } | EntryState::Thought { text } => {
                text[base_bytes..].to_owned()
            }
            _ => unreachable!(),
        };
        let index = self.base.checked_add(row_idx).ok_or(ERR_INVALID)?;
        let from = self
            .base
            .checked_add(self.painted.len())
            .ok_or(ERR_INVALID)?;
        let status = self.compute_status(true);
        let append = json!({
            "index": index,
            "kind": kind.as_str(),
            "anchor": self.entries[slot_idx].anchor,
            "baseBytes": base_bytes,
            "text": delta,
        });
        let frame = self.build_frame(from, Vec::new(), Some(append), status, true)?;

        let update = updates.pop().expect("single update present");
        self.entries[slot_idx].state = update.state;
        self.last_running = Some(true);
        self.last_status = Some(status);
        Ok(Some(frame))
    }

    fn apply_existing_update(
        &mut self,
        slot_idx: usize,
        mut next_state: EntryState,
        running: bool,
        diffs: &mut HashMap<usize, SlotDiff>,
    ) {
        if matches!(next_state, EntryState::TurnEnd { .. }) {
            self.has_turn_end = true;
        }
        let slot = &mut self.entries[slot_idx];
        let was_visible = slot.painted_row.is_some();

        // Preserve any previously attached turnEnd until `reconcile_turn_ends` recalculates it.
        match (&mut slot.state, &mut next_state) {
            (
                EntryState::User {
                    turn_end: prev_end, ..
                },
                EntryState::User {
                    turn_end: next_end, ..
                },
            )
            | (
                EntryState::Agent {
                    turn_end: prev_end, ..
                },
                EntryState::Agent {
                    turn_end: next_end, ..
                },
            ) => {
                *next_end = prev_end.clone();
            }
            _ => {}
        }

        let diff = match (&slot.state, &next_state) {
            (
                EntryState::Agent {
                    text: prev,
                    at: prev_at,
                    turn_end: prev_end,
                    ..
                },
                EntryState::Agent {
                    text: next,
                    at: next_at,
                    streaming: next_streaming,
                    ..
                },
            ) => {
                let now_visible = !next.is_empty() || (*next_streaming && running);
                if prev == next && prev_at == next_at && was_visible == now_visible {
                    None
                } else if was_visible
                    && now_visible
                    && prev_at == next_at
                    && prev_end.is_none()
                    && next.len() > prev.len()
                    && next.starts_with(prev.as_str())
                {
                    Some(SlotDiff::SuffixAppend {
                        kind: AppendKind::Assistant,
                        base_bytes: prev.len(),
                        delta: next[prev.len()..].to_owned(),
                    })
                } else {
                    Some(SlotDiff::Changed)
                }
            }
            (EntryState::Thought { text: prev }, EntryState::Thought { text: next }) => {
                let now_visible = !next.is_empty();
                if prev == next && was_visible == now_visible {
                    None
                } else if was_visible
                    && now_visible
                    && next.len() > prev.len()
                    && next.starts_with(prev.as_str())
                {
                    Some(SlotDiff::SuffixAppend {
                        kind: AppendKind::Thinking,
                        base_bytes: prev.len(),
                        delta: next[prev.len()..].to_owned(),
                    })
                } else {
                    Some(SlotDiff::Changed)
                }
            }
            (
                EntryState::User {
                    wire: a,
                    steered: sa,
                    resets_turn: ra,
                    ..
                },
                EntryState::User {
                    wire: b,
                    steered: sb,
                    resets_turn: rb,
                    ..
                },
            ) if a == b && sa == sb && ra == rb => None,
            (
                EntryState::Tool {
                    wire: a,
                    pending_permission: pa,
                    ..
                },
                EntryState::Tool {
                    wire: b,
                    pending_permission: pb,
                    ..
                },
            ) if a == b && pa == pb => None,
            (
                EntryState::Notice {
                    wire: a,
                    background_ended: ba,
                    terminal_status: ta,
                },
                EntryState::Notice {
                    wire: b,
                    background_ended: bb,
                    terminal_status: tb,
                },
            ) if a == b && ba == bb && ta == tb => None,
            (
                EntryState::Compaction {
                    summary: sa,
                    status: sta,
                },
                EntryState::Compaction {
                    summary: sb,
                    status: stb,
                },
            ) if sa == sb && sta == stb => None,
            (EntryState::TurnEnd { wire_end: a }, EntryState::TurnEnd { wire_end: b })
                if a == b =>
            {
                None
            }
            (EntryState::Other { wire: a }, EntryState::Other { wire: b }) if a == b => None,
            _ => Some(SlotDiff::Changed),
        };

        slot.state = next_state;
        if let Some(d) = diff {
            diffs.insert(slot_idx, d);
        }
    }

    fn reconcile_turn_ends(&mut self, diffs: &mut HashMap<usize, SlotDiff>) {
        let mut attached: HashMap<usize, Value> = HashMap::new();
        let mut turn_user_slot: Option<usize> = None;
        let mut turn_last_assistant_slot: Option<usize> = None;
        let mut turn_ended = false;

        for (idx, slot) in self.entries.iter().enumerate() {
            match &slot.state {
                EntryState::TurnEnd { wire_end } => {
                    if !turn_ended {
                        turn_ended = true;
                        if let Some(we) = wire_end {
                            let stop_reason =
                                we.get("stopReason").and_then(Value::as_str).unwrap_or("");
                            if let Some(target) = turn_last_assistant_slot {
                                attached.insert(target, we.clone());
                            } else if let Some(target) = turn_user_slot
                                && stop_reason != "end_turn"
                            {
                                attached.insert(target, we.clone());
                            }
                        }
                    }
                }
                EntryState::User {
                    wire,
                    steered,
                    resets_turn,
                    ..
                } => {
                    if *resets_turn {
                        turn_user_slot = None;
                        turn_last_assistant_slot = None;
                        turn_ended = false;
                    }
                    if !*steered
                        && wire
                            .as_ref()
                            .and_then(|w| w.get("kind"))
                            .and_then(Value::as_str)
                            == Some("user")
                    {
                        turn_user_slot = Some(idx);
                    }
                }
                EntryState::Notice {
                    background_ended: true,
                    ..
                } => {
                    turn_user_slot = None;
                    turn_last_assistant_slot = None;
                    turn_ended = false;
                }
                EntryState::Agent { text, .. } => {
                    if turn_ended {
                        turn_user_slot = None;
                        turn_last_assistant_slot = None;
                        turn_ended = false;
                    }
                    if !trim_js(text).is_empty() {
                        turn_last_assistant_slot = Some(idx);
                    }
                }
                EntryState::Tool { .. }
                | EntryState::Thought { .. }
                | EntryState::Compaction { .. } => {
                    if turn_ended {
                        turn_user_slot = None;
                        turn_last_assistant_slot = None;
                        turn_ended = false;
                    }
                }
                EntryState::Notice { .. } | EntryState::Other { .. } => {}
            }
        }

        for (idx, slot) in self.entries.iter_mut().enumerate() {
            match &mut slot.state {
                EntryState::User { turn_end, .. } | EntryState::Agent { turn_end, .. } => {
                    let next = attached.remove(&idx);
                    if *turn_end != next {
                        *turn_end = next;
                        // A turnEnd change alters metadata on the row and cannot use ThreadAppend.
                        diffs.insert(idx, SlotDiff::Changed);
                    }
                }
                _ => {}
            }
        }
    }

    fn has_pending_permission(&self) -> bool {
        self.entries.iter().any(|slot| {
            matches!(
                slot.state,
                EntryState::Tool {
                    pending_permission: true,
                    ..
                }
            )
        })
    }

    pub fn contains_entry(&self, id: &str) -> bool {
        self.index_by_id.contains_key(id)
    }

    pub fn permits(&self, entry: &str, request: &str, binding: &str, option: &str) -> bool {
        let Some(&idx) = self.index_by_id.get(entry) else {
            return false;
        };
        let EntryState::Tool {
            pending_permission: true,
            wire,
            ..
        } = &self.entries[idx].state
        else {
            return false;
        };
        wire["entry"] == entry
            && wire["request"] == request
            && wire["binding"] == binding
            && wire["options"]
                .as_array()
                .is_some_and(|list| list.iter().any(|item| item["id"] == option))
    }

    /// Rebuild the settled prefix only. The active suffix can be ahead of
    /// SQLite and includes permission cards the idle reader cannot resolve.
    pub fn reattach(
        &mut self,
        profile: &std::path::Path,
        id: usize,
        epoch: u32,
        live_start: i64,
        before: Option<u64>,
    ) -> Result<super::HistoryReplay, &'static str> {
        let before = before
            .map(i64::try_from)
            .transpose()
            .map_err(|_| ERR_INVALID)?;
        if live_start < 0 || before.is_some_and(|n| n <= 0 || n > live_start) {
            return Err(ERR_INVALID);
        }
        let mut page = super::replay_impl(
            profile,
            id,
            epoch.into(),
            &self.session,
            before,
            Some(live_start),
        )?;
        let frame = page.frames.first_mut().ok_or(ERR_SNAPSHOT)?;
        let rows = frame["messages"].as_array_mut().ok_or(ERR_SNAPSHOT)?;
        let base = rows.len();
        rows.extend(self.materialize_rows(&self.painted));
        frame["running"] = Value::Bool(true);
        frame["info"]["status"] = Value::from(self.compute_status(true));
        super::verify_frame_size(frame)?;
        self.id = id;
        self.epoch = epoch;
        self.base = base;
        self.more = page.older.is_some();
        Ok(page)
    }

    fn terminal_failure_status(&self) -> Option<&'static str> {
        for slot in self.entries.iter().rev() {
            match &slot.state {
                EntryState::TurnEnd { .. }
                | EntryState::User {
                    resets_turn: true, ..
                } => return None,
                EntryState::Notice {
                    terminal_status: Some(st),
                    ..
                } => return Some(st),
                _ => {}
            }
        }
        None
    }

    fn compute_status(&self, running: bool) -> &'static str {
        if running {
            if self.has_pending_permission() {
                "awaiting_permission"
            } else {
                "running"
            }
        } else {
            self.terminal_failure_status().unwrap_or("ready")
        }
    }

    fn materialize_rows(&self, slot_indices: &[usize]) -> Vec<Value> {
        slot_indices
            .iter()
            .map(|&idx| materialize_slot(&self.entries[idx]))
            .collect()
    }

    fn build_frame(
        &self,
        from: usize,
        messages: Vec<Value>,
        append: Option<Value>,
        status: &'static str,
        running: bool,
    ) -> Result<Value, &'static str> {
        let mut frame = Map::with_capacity(11);
        frame.insert("v".to_owned(), Value::from(WIRE_VERSION));
        frame.insert("op".to_owned(), Value::String("thread".to_owned()));
        frame.insert("id".to_owned(), Value::from(self.id));
        frame.insert("epoch".to_owned(), Value::from(self.epoch));
        frame.insert("from".to_owned(), Value::from(from));
        frame.insert("messages".to_owned(), Value::Array(messages));
        if let Some(app) = append {
            frame.insert("append".to_owned(), app);
        }
        let mut info = json!({ "status": status });
        if let Some(model) = &self.model {
            info["model"] = Value::String(model.clone());
        }
        if let Some(effort) = &self.effort {
            info["effort"] = Value::String(effort.clone());
        }
        if let Some(plan) = &self.task_plan {
            info["taskPlan"] = plan.clone();
        }
        frame.insert("info".to_owned(), info);
        frame.insert("running".to_owned(), Value::Bool(running));
        frame.insert("more".to_owned(), Value::Bool(self.more));
        frame.insert("queue".to_owned(), Value::Array(self.queue.clone()));
        frame.insert(
            "paused".to_owned(),
            Value::Bool(!running && !self.queue.is_empty()),
        );

        let value = Value::Object(frame);
        let bytes = serde_json::to_vec(&value).map_err(|_| ERR_SNAPSHOT)?;
        if bytes.len() + 1 > MAX_WIRE_FRAME_BYTES {
            return Err(ERR_SNAPSHOT);
        }
        Ok(value)
    }
}

impl EntryState {
    fn is_visible(&self, running: bool) -> bool {
        match self {
            Self::User { wire, .. } | Self::Notice { wire, .. } | Self::Other { wire } => {
                wire.is_some()
            }
            Self::Agent {
                text, streaming, ..
            } => !text.is_empty() || (*streaming && running),
            Self::Thought { text } => !text.is_empty(),
            Self::Tool { .. } | Self::Compaction { .. } => true,
            Self::TurnEnd { .. } => false,
        }
    }
}

fn project_via_history(session_id: &str, entry: &Value) -> Result<Option<Value>, &'static str> {
    let empty = HashSet::new();
    let (mut messages, _, _) =
        map_thread_entries(session_id, std::slice::from_ref(entry), None, &empty)
            .map_err(|_| ERR_INVALID)?;
    Ok(messages.pop())
}

fn materialize_slot(slot: &EntrySlot) -> Value {
    match &slot.state {
        EntryState::User {
            wire: Some(w),
            turn_end,
            ..
        } => {
            let mut out = w.clone();
            if let Some(te) = turn_end
                && let Some(obj) = out.as_object_mut()
            {
                obj.insert("turnEnd".to_owned(), te.clone());
            }
            out
        }
        EntryState::Agent {
            text, at, turn_end, ..
        } => {
            let mut m = Map::with_capacity(5);
            m.insert("kind".to_owned(), Value::String("assistant".to_owned()));
            m.insert("text".to_owned(), Value::String(text.clone()));
            if let Some(ts) = at {
                m.insert("at".to_owned(), Value::from(*ts));
            }
            if let Some(te) = turn_end {
                m.insert("turnEnd".to_owned(), te.clone());
            }
            m.insert("anchor".to_owned(), Value::String(slot.anchor.clone()));
            Value::Object(m)
        }
        EntryState::Thought { text } => json!({
            "kind": "tool",
            "title": "Thinking",
            "body": text,
            "anchor": slot.anchor,
        }),
        EntryState::Tool { wire, .. } => wire.clone(),
        EntryState::Notice { wire: Some(w), .. } | EntryState::Other { wire: Some(w) } => w.clone(),
        EntryState::Compaction { summary, status } => json!({
            "kind": "tool",
            "title": format!("Compaction ({status})"),
            "body": summary,
            "anchor": slot.anchor,
        }),
        _ => unreachable!("only visible slots are materialized"),
    }
}

fn parse_tool_state(
    session_id: &str,
    entry_id: &str,
    anchor: &str,
    obj: Map<String, Value>,
    running: bool,
) -> Result<EntryState, &'static str> {
    let raw_status = obj
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| {
            matches!(
                *s,
                "pending" | "in_progress" | "completed" | "failed" | "cancelled"
            )
        })
        .ok_or(ERR_INVALID)?;
    let tool_kind = obj
        .get("toolKind")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID)?;
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID)?;
    let has_pending_perm = obj.get("permission").is_some_and(|v| !v.is_null());
    let has_perm_result = obj.get("permissionResult").is_some_and(|v| !v.is_null());

    if has_pending_perm && running {
        let items = obj
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let locations = obj
            .get("locations")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let wire = map_pending_permission_tool(
            session_id, entry_id, anchor, &obj, tool_kind, title, items, locations,
        )?;
        return Ok(EntryState::Tool {
            open_raw: Some(Value::Object(obj)),
            wire,
            pending_permission: true,
        });
    }

    // Settled tools (and settled permissions) delegate directly to history.rs.
    if has_pending_perm
        || has_perm_result
        || !running
        || !matches!(raw_status, "pending" | "in_progress")
    {
        let raw = Value::Object(obj);
        let wire = project_via_history(session_id, &raw)?.ok_or(ERR_INVALID)?;
        return Ok(EntryState::Tool {
            open_raw: None,
            wire,
            pending_permission: false,
        });
    }

    // Live running tool without permission: keep active status (`pending` / `in_progress`).
    let wire = map_live_running_tool(entry_id, anchor, &obj, tool_kind, title, raw_status);
    Ok(EntryState::Tool {
        open_raw: Some(Value::Object(obj)),
        wire,
        pending_permission: false,
    })
}

fn map_live_running_tool(
    entry_id: &str,
    anchor: &str,
    obj: &Map<String, Value>,
    tool_kind: &str,
    title: &str,
    status: &str,
) -> Value {
    if let Some(elic) = obj
        .get("elicitation")
        .and_then(Value::as_object)
        .filter(|e| e.get("kind").and_then(Value::as_str) == Some("url"))
    {
        let server =
            review::sanitize_authorization_server(elic.get("server").and_then(Value::as_str))
                .unwrap_or_default();
        return json!({
            "kind": "tool",
            "title": server,
            "body": "",
            "info": {
                "kind": tool_kind,
                "status": status,
                "path": Value::Null,
                "changes": [],
            },
            "anchor": anchor,
        });
    }

    let items = obj
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let locations = obj
        .get("locations")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let raw_input = obj.get("rawInput").and_then(Value::as_str);
    let description = obj.get("description").and_then(Value::as_str);
    let (images, generated_images) =
        project_tool_images(entry_id, tool_kind, status, title, items, locations);
    let display = mcp_display(tool_kind, title, raw_input);
    let drawing = if display.is_none() && images.is_empty() {
        project_drawing(obj, status, items)
    } else {
        None
    };
    let path_val = locations
        .first()
        .and_then(Value::as_object)
        .and_then(|l| l.get("path"))
        .and_then(Value::as_str)
        .map(relative_display_path_null_project);

    let mut info = Map::new();
    info.insert("kind".to_owned(), Value::String(tool_kind.to_owned()));
    info.insert("status".to_owned(), Value::String(status.to_owned()));
    if let Some(d) = display {
        info.insert("mcpDisplay".to_owned(), d);
    }
    info.insert(
        "path".to_owned(),
        path_val.map_or(Value::Null, Value::String),
    );
    info.insert("changes".to_owned(), Value::Array(Vec::new()));
    if !images.is_empty() {
        info.insert("images".to_owned(), Value::Array(images));
    }
    if generated_images {
        info.insert("generatedImages".to_owned(), Value::Bool(true));
    }
    if let Some(dr) = drawing {
        info.insert("drawing".to_owned(), Value::String(dr.to_owned()));
    }

    let body = if drawing.is_some() {
        String::new()
    } else {
        format_tool_body(items, locations, raw_input, description, status)
    };

    json!({
        "kind": "tool",
        "title": title,
        "body": body,
        "info": Value::Object(info),
        "anchor": anchor,
    })
}

#[allow(clippy::too_many_arguments)]
fn map_pending_permission_tool(
    session_id: &str,
    entry_id: &str,
    anchor: &str,
    obj: &Map<String, Value>,
    tool_kind: &str,
    raw_title: &str,
    items: &[Value],
    locations: &[Value],
) -> Result<Value, &'static str> {
    let pending = obj
        .get("permission")
        .and_then(Value::as_object)
        .ok_or(ERR_INVALID)?;
    let has_questions = pending.get("questions").is_some_and(|v| !v.is_null());
    let pending_elic = pending.get("elicitation").filter(|v| !v.is_null());
    let entry_elic = obj.get("elicitation").filter(|v| !v.is_null());
    let structured = has_questions || pending_elic.is_some() || entry_elic.is_some();
    let is_url_elicitation = pending_elic
        .and_then(Value::as_object)
        .and_then(|e| e.get("kind"))
        .and_then(Value::as_str)
        == Some("url")
        || entry_elic
            .and_then(Value::as_object)
            .and_then(|e| e.get("kind"))
            .and_then(Value::as_str)
            == Some("url");
    let plan = pending.get("plan").and_then(Value::as_object);
    let question = obj.get("question").and_then(Value::as_str);
    let reason = pending.get("reason").and_then(Value::as_str);

    let title = if is_url_elicitation {
        let server = pending_elic
            .or(entry_elic)
            .and_then(Value::as_object)
            .and_then(|e| e.get("server"))
            .and_then(Value::as_str);
        review::sanitize_authorization_server(server).unwrap_or_default()
    } else {
        raw_title.to_owned()
    };

    let detail = if is_url_elicitation {
        String::new()
    } else if structured || plan.is_some() || question.is_some() {
        let mut parts: Vec<&str> = Vec::new();
        if !structured
            && let Some(q) = question
            && !q.is_empty()
        {
            parts.push(q);
        }
        if let Some(r) = reason
            && !r.is_empty()
        {
            parts.push(r);
        }
        if let Some(md) = plan.and_then(|p| p.get("markdown")).and_then(Value::as_str)
            && !md.is_empty()
        {
            parts.push(md);
        }
        if let Some(msg) = pending_elic
            .and_then(Value::as_object)
            .filter(|e| e.get("kind").and_then(Value::as_str) == Some("form"))
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            && !msg.is_empty()
        {
            parts.push(msg);
        }
        parts.join("\n\n")
    } else {
        format_pending_permission_detail(obj, reason, items, locations)
    };

    let risky = pending
        .get("risky")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| matches!(tool_kind, "execute" | "delete"));
    let risk = match pending.get("risk").and_then(Value::as_str) {
        Some(r @ ("safe" | "risky" | "destructive")) => r,
        _ => {
            if risky {
                "risky"
            } else {
                "safe"
            }
        }
    };

    let mut card = Map::new();
    card.insert("kind".to_owned(), Value::String("permission".to_owned()));
    card.insert("entry".to_owned(), Value::String(entry_id.to_owned()));
    card.insert("title".to_owned(), Value::String(title));
    card.insert("detail".to_owned(), Value::String(detail));
    if !is_url_elicitation && let Some(q) = question {
        card.insert("question".to_owned(), Value::String(q.to_owned()));
    }
    card.insert("approved".to_owned(), Value::Null);
    if let Some(req) = pending.get("requestId").and_then(Value::as_str) {
        card.insert("request".to_owned(), Value::String(req.to_owned()));
    }
    card.insert("risk".to_owned(), Value::String(risk.to_owned()));

    let valid_request = pending
        .get("requestId")
        .and_then(Value::as_str)
        .and_then(parse_entry_id)
        .is_some();
    let has_result = obj.get("permissionResult").is_some_and(|v| !v.is_null());
    let has_invalid_plan = pending
        .get("plan")
        .is_some_and(|v| !v.is_null() && !v.is_object());

    // Native turns answer permissions with a single option id via runtime::Input::Choice.
    // Structured asks/elicitations, conflicting results, or invalid option lists fail closed.
    let validated_options = if valid_request && !has_result && !structured && !has_invalid_plan {
        pending
            .get("options")
            .and_then(Value::as_array)
            .and_then(|arr| validate_permission_options(arr))
    } else {
        None
    };

    if let Some(options) = validated_options {
        let has_note = options
            .iter()
            .any(|o| o.get("note") == Some(&Value::Bool(true)));
        let browser = options.iter().any(|o| o["id"] == "open_browser_once")
            && pending
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(|id| id.strip_prefix("url-"))
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
        if browser {
            let server =
                review::sanitize_authorization_server(raw_title.strip_prefix("Open link from "))
                    .ok_or(ERR_INVALID)?;
            let origin = obj
                .get("description")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID)?;
            if review::authorization_origin(origin).as_deref() != Some(origin)
                || plan.is_some()
                || question.is_some()
                || has_note
                || options.len() != 2
                || options[0]["id"] != "open_browser_once"
                || options[0]["kind"] != "allow_once"
                || options[1]["id"] != "decline"
                || options[1]["kind"] != "reject_once"
            {
                return Err(ERR_INVALID);
            }
            card.insert("title".to_owned(), json!(server));
            card.insert("detail".to_owned(), json!(""));
            card.insert(
                "authorization".to_owned(),
                json!({"server":server,"origin":origin,"canOpen":true}),
            );
        }
        card.insert("options".to_owned(), Value::Array(options));
        if !browser && plan.is_none() && question.is_none() && !has_note {
            card.insert("quickActions".to_owned(), Value::Bool(true));
        }
        let payload =
            serde_json::to_string(&(session_id, &card, Value::Null)).map_err(|_| ERR_INVALID)?;
        let digest = Sha256::digest(payload.as_bytes());
        let binding = hex_lower(&digest[..]);
        card.insert("binding".to_owned(), Value::String(binding));
    } else {
        card.insert("options".to_owned(), Value::Array(Vec::new()));
        card.insert("unsupported".to_owned(), Value::Bool(true));
    }

    card.insert("anchor".to_owned(), Value::String(anchor.to_owned()));
    Ok(Value::Object(card))
}

fn validate_permission_options(raw_options: &[Value]) -> Option<Vec<Value>> {
    if raw_options.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(raw_options.len());
    let mut seen = HashSet::with_capacity(raw_options.len());

    for raw in raw_options {
        let obj = raw.as_object()?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .and_then(parse_entry_id)?;
        if !seen.insert(id) {
            return None;
        }
        let kind = match obj.get("kind").and_then(Value::as_str)? {
            k @ ("allow_once" | "allow_always" | "reject_once" | "reject_always") => k,
            _ => return None,
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !trim_js(s).is_empty())?;
        let description = match obj.get("description") {
            None => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => return None,
        };
        let preferred = match obj.get("preferred") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return None,
        };
        let note = match obj.get("note") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return None,
        };

        let mut mapped = Map::with_capacity(6);
        mapped.insert("id".to_owned(), Value::String(id.to_owned()));
        mapped.insert("name".to_owned(), Value::String(name.to_owned()));
        mapped.insert("kind".to_owned(), Value::String(kind.to_owned()));
        if let Some(desc) = description {
            mapped.insert("description".to_owned(), Value::String(desc.to_owned()));
        }
        if let Some(pref) = preferred {
            mapped.insert("preferred".to_owned(), Value::Bool(pref));
        }
        if let Some(n) = note {
            mapped.insert("note".to_owned(), Value::Bool(n));
        }
        out.push(Value::Object(mapped));
    }
    Some(out)
}

fn format_pending_permission_detail(
    entry: &Map<String, Value>,
    reason: Option<&str>,
    items: &[Value],
    locations: &[Value],
) -> String {
    let Some(reason) = reason.filter(|s| !s.is_empty()) else {
        return format_permission_detail(entry, items, locations);
    };
    let mut segments: Vec<String> = Vec::new();
    let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
    if let Some(q) = entry
        .get("question")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        segments.push(q.to_owned());
    }
    segments.push(reason.to_owned());
    if let Some(desc) = entry
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != title)
    {
        segments.push(desc.to_owned());
    }
    if let Some(ri) = entry
        .get("rawInput")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && !segments.iter().any(|s| s == ri)
    {
        segments.push(ri.to_owned());
    }
    let locs = format_locations(locations);
    if !locs.is_empty() && !segments.iter().any(|s| s == &locs) {
        segments.push(locs);
    }
    let output = format_tool_output(items);
    if !output.is_empty() && !segments.iter().any(|s| s == &output) {
        segments.push(output);
    }
    if segments.is_empty() {
        title.to_owned()
    } else {
        segments.join("\n\n")
    }
}
