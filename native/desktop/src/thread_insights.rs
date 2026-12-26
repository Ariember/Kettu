//! In-session thread insights state, `insights` desktop service client, and
//! live event/reply handling for GPUI `--live` mode.
//!
//! Covers all 9 upstream thread-insight RPCs:
//! `sessions.pageWindow`, `sessions.entry`, `sessions.modelRequestsOverview`,
//! `sessions.outputs`, `sessions.outlineTitles` (+ `sessions.outline`),
//! `sessions.translateThought`, `sessions.usages`, `sessions.contextEstimates`,
//! and `sessions.sendOriginal`.
pub(crate) mod model;
mod view;

use std::collections::{BTreeMap, BTreeSet};

use gpui::{Context, Window};
use serde_json::{Value, json};

use model::{
    EntryKind, MAX_CACHED_THOUGHT_TRANSLATIONS, THOUGHT_TRANSLATE_MAX_CHARS,
    WireContextEstimatesReply, WireEntryReply, WireOutlineReply, WireOutlineTitlesReply,
    WireOutputsReply, WireOverviewReply, WirePageWindowReply, WireSendOriginalReply,
    WireTranslateThoughtReply, WireUsagesReply, detect_newly_finished_thought,
    thought_needs_translation,
};
pub(crate) use model::{
    InsightsTab, OutlineEntry, SessionInsights, ThoughtTranslation, ThoughtViewMode,
};

use crate::{Workbench, host::live};

const DEFAULT_WINDOW_STEP: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingOp {
    PageWindow {
        id: usize,
        handle: Option<String>,
        auto_translate_poll: bool,
    },
    Entry {
        id: usize,
        entry_id: String,
    },
    ModelRequestsOverview {
        id: usize,
    },
    Outputs {
        id: usize,
    },
    Outline {
        id: usize,
        auto_titles: bool,
    },
    OutlineTitles {
        id: usize,
    },
    TranslateThought {
        id: usize,
        key: String,
        entry_id: Option<String>,
        anchor: Option<String>,
        language: String,
        source_text: String,
        auto: bool,
    },
    Usages {
        id: usize,
    },
    ContextEstimates {
        id: usize,
    },
    SendOriginal {
        id: usize,
        entry_id: String,
    },
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) open: bool,
    pub(super) active_tab: InsightsTab,
    pub(super) rows: BTreeMap<usize, SessionInsights>,
    pending: BTreeMap<u32, PendingOp>,
}

struct ThoughtTranslateRequest {
    id: usize,
    entry_id: Option<String>,
    anchor: Option<String>,
    text: String,
    language: Option<String>,
    auto: bool,
}

impl State {
    #[cfg(test)]
    pub(crate) fn row(&self, id: usize) -> Option<&SessionInsights> {
        self.rows.get(&id)
    }

    pub(super) fn entry_mut(&mut self, id: usize, handle: Option<&str>) -> &mut SessionInsights {
        let entry = self.rows.entry(id).or_default();
        if let Some(h) = handle
            && !h.is_empty()
        {
            entry.handle = h.to_owned();
        }
        entry
    }

    pub(crate) fn disconnect(&mut self) {
        self.pending.clear();
        for row in self.rows.values_mut() {
            row.outline.loading = false;
            row.outline.titling = false;
            row.window.loading = false;
            row.auto_sync_inflight = false;
            row.loading_entry = false;
            row.overview.loading = false;
            row.outputs.loading = false;
            row.estimates.loading = false;
            row.usages.loading = false;
            row.sending_original.clear();
            for tr in row.thoughts.values_mut() {
                tr.loading = false;
            }
        }
    }

    pub(crate) fn drop_session(&mut self, id: usize) {
        self.rows.remove(&id);
        self.pending.retain(|_, op| op.session_id() != id);
    }

    fn record_pending(&mut self, token: u32, op: PendingOp) {
        self.pending.insert(token, op);
    }

    fn take_pending(&mut self, token: u32) -> Option<PendingOp> {
        self.pending.remove(&token)
    }

    fn apply_stale(&mut self, id: usize, kinds: &[String]) {
        let Some(row) = self.rows.get_mut(&id) else {
            return;
        };
        for kind in kinds {
            row.stale.insert(kind.clone());
        }
    }

    fn apply_reply(&mut self, op: &PendingOp, result: &Result<Value, String>) -> ApplyOutcome {
        match result {
            Err(code) => {
                let code = if code.trim().is_empty() {
                    "request_failed".to_owned()
                } else {
                    code.clone()
                };
                self.apply_error(op, &code)
            }
            Ok(value) => self.apply_success(op, value),
        }
    }

    fn apply_error(&mut self, op: &PendingOp, code: &str) -> ApplyOutcome {
        match op {
            PendingOp::PageWindow { id, .. } => {
                let row = self.entry_mut(*id, None);
                row.window.loading = false;
                row.auto_sync_inflight = false;
                row.window.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::Entry { id, entry_id } => {
                let row = self.entry_mut(*id, None);
                if row.inspecting_entry.as_deref() == Some(entry_id.as_str()) {
                    row.loading_entry = false;
                    row.full_entry_error = Some(code.to_owned());
                }
                ApplyOutcome::Updated
            }
            PendingOp::ModelRequestsOverview { id } => {
                let row = self.entry_mut(*id, None);
                row.overview.loading = false;
                row.overview.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::Outputs { id } => {
                let row = self.entry_mut(*id, None);
                row.outputs.loading = false;
                row.outputs.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::Outline { id, .. } => {
                let row = self.entry_mut(*id, None);
                row.outline.loading = false;
                row.outline.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::OutlineTitles { id } => {
                let row = self.entry_mut(*id, None);
                row.outline.titling = false;
                row.outline.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::TranslateThought { id, key, auto, .. } => {
                let row = self.entry_mut(*id, None);
                if *auto && matches!(code, "unavailable" | "no_agent" | "unsupported") {
                    row.thoughts.remove(key);
                    row.thought_order.retain(|k| k != key);
                } else if let Some(tr) = row.thoughts.get_mut(key) {
                    tr.loading = false;
                    tr.error = Some(code.to_owned());
                }
                ApplyOutcome::Updated
            }
            PendingOp::Usages { id } => {
                let row = self.entry_mut(*id, None);
                row.usages.loading = false;
                row.usages.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::ContextEstimates { id } => {
                let row = self.entry_mut(*id, None);
                row.estimates.loading = false;
                row.estimates.error = Some(code.to_owned());
                ApplyOutcome::Updated
            }
            PendingOp::SendOriginal { id, entry_id } => {
                let row = self.entry_mut(*id, None);
                row.sending_original.remove(entry_id);
                ApplyOutcome::NotifyError(code.to_owned())
            }
        }
    }

    fn apply_success(&mut self, op: &PendingOp, value: &Value) -> ApplyOutcome {
        match op {
            PendingOp::PageWindow {
                id,
                handle,
                auto_translate_poll,
            } => {
                let Ok(reply) = serde_json::from_value::<WirePageWindowReply>(value.clone()) else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "pageWindow" {
                    return self.apply_error(op, "request_failed");
                }
                if let Some(expected) = handle.as_deref()
                    && !expected.is_empty()
                    && reply.handle != expected
                {
                    return ApplyOutcome::Ignored;
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.window.loading = false;
                row.auto_sync_inflight = false;
                row.window.error = None;
                row.window.entries = reply.entries;
                row.window.older = reply.older;
                row.window.newer = reply.newer;
                row.window.truncated = reply.truncated;
                row.stale.remove("entries");

                for entry in &row.window.entries {
                    if !entry.anchor.is_empty() {
                        row.thought_anchor_index
                            .insert(entry.anchor.clone(), entry.entry_id.clone());
                        if let Some(tr) = row.thoughts.remove(&entry.anchor) {
                            row.thoughts.entry(entry.entry_id.clone()).or_insert(tr);
                            for slot in &mut row.thought_order {
                                if slot == &entry.anchor {
                                    *slot = entry.entry_id.clone();
                                }
                            }
                        }
                    }
                }

                let mut newest_finished: Option<(String, String)> = None;
                if !row.thought_snapshot_seeded {
                    for entry in &row.window.entries {
                        if entry.kind == EntryKind::Thought && !entry.streaming {
                            row.seen_finished_thoughts.insert(entry.entry_id.clone());
                            if !entry.anchor.is_empty() {
                                row.seen_finished_thought_anchors
                                    .insert(entry.anchor.clone());
                            }
                        }
                    }
                    row.thought_snapshot_seeded = true;
                } else {
                    for entry in &row.window.entries {
                        if entry.kind == EntryKind::Thought && !entry.streaming {
                            let new_id = row.seen_finished_thoughts.insert(entry.entry_id.clone());
                            let new_anchor = entry.anchor.is_empty()
                                || row
                                    .seen_finished_thought_anchors
                                    .insert(entry.anchor.clone());
                            if new_id
                                && new_anchor
                                && entry.translatable
                                && !entry.text.trim().is_empty()
                            {
                                newest_finished =
                                    Some((entry.entry_id.clone(), entry.text.clone()));
                            }
                        }
                    }
                }
                if *auto_translate_poll && let Some((entry_id, text)) = newest_finished {
                    ApplyOutcome::AutoTranslateThought {
                        id: *id,
                        entry_id,
                        text,
                    }
                } else {
                    ApplyOutcome::Updated
                }
            }
            PendingOp::Entry { id, entry_id } => {
                let Ok(reply) = serde_json::from_value::<WireEntryReply>(value.clone()) else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "entry" {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                if row.inspecting_entry.as_deref() == Some(entry_id.as_str()) {
                    row.loading_entry = false;
                    row.full_entry_error = None;
                    row.full_entry = Some(reply.entry);
                }
                ApplyOutcome::Updated
            }
            PendingOp::ModelRequestsOverview { id } => {
                let Ok(reply) = serde_json::from_value::<WireOverviewReply>(value.clone()) else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "modelRequestsOverview" {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.overview.loaded = true;
                row.overview.loading = false;
                row.overview.available = reply.available;
                row.overview.overview = reply.overview;
                row.overview.error = None;
                row.stale.remove("modelRequestsOverview");
                ApplyOutcome::Updated
            }
            PendingOp::Outputs { id } => {
                let Ok(reply) = serde_json::from_value::<WireOutputsReply>(value.clone()) else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "outputs" {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.outputs.loaded = true;
                row.outputs.loading = false;
                row.outputs.outputs = Some(reply.outputs);
                row.outputs.error = None;
                row.stale.remove("outputs");
                ApplyOutcome::Updated
            }
            PendingOp::Outline { id, auto_titles } => {
                let Ok(reply) = serde_json::from_value::<WireOutlineReply>(value.clone()) else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "outline" {
                    return self.apply_error(op, "request_failed");
                }
                let has_untitled = reply
                    .entries
                    .iter()
                    .any(|item| item.title.is_none() && !item.text.trim().is_empty());
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.outline.loading = false;
                row.outline.error = None;
                row.outline.entries = reply.entries;
                row.outline.truncated = reply.truncated;
                row.stale.remove("outline");
                if *auto_titles && has_untitled {
                    ApplyOutcome::RequestOutlineTitles(*id)
                } else {
                    ApplyOutcome::Updated
                }
            }
            PendingOp::OutlineTitles { id } => {
                let Ok(reply) = serde_json::from_value::<WireOutlineTitlesReply>(value.clone())
                else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "outlineTitles" {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.outline.titling = false;
                row.outline.error = None;
                for title in reply.titles {
                    if let Some(target) = row
                        .outline
                        .entries
                        .iter_mut()
                        .find(|item| item.pos == title.pos)
                    {
                        target.title = Some(title.title);
                    }
                }
                ApplyOutcome::Updated
            }
            PendingOp::TranslateThought {
                id,
                key,
                entry_id,
                anchor,
                language,
                source_text,
                auto,
            } => {
                let Ok(reply) = serde_json::from_value::<WireTranslateThoughtReply>(value.clone())
                else {
                    return self.apply_error(op, "request_failed");
                };
                let entry_matches = entry_id
                    .as_deref()
                    .is_none_or(|expected| reply.entry_id == expected);
                let anchor_matches = anchor.as_deref().is_none_or(|expected| {
                    reply.anchor.as_deref().is_none_or(|got| got == expected)
                });
                if reply.action != "translateThought"
                    || reply.entry_id.is_empty()
                    || !entry_matches
                    || !anchor_matches
                {
                    return self.apply_error(op, "request_failed");
                }
                if reply.translation.trim().is_empty() {
                    if *auto {
                        let row = self.entry_mut(*id, Some(&reply.handle));
                        row.thoughts.remove(key);
                        row.thought_order.retain(|k| k != key);
                        return ApplyOutcome::Updated;
                    }
                    return self.apply_error(op, "empty_text");
                }
                let canonical_id = reply.entry_id;
                let row = self.entry_mut(*id, Some(&reply.handle));
                if key != &canonical_id {
                    row.thoughts.remove(key);
                    row.thought_order.retain(|k| k != key);
                }
                let resolved_anchor = reply.anchor.as_deref().or(anchor.as_deref());
                if let Some(a) = resolved_anchor
                    && !a.is_empty()
                {
                    row.thought_anchor_index
                        .insert(a.to_owned(), canonical_id.clone());
                    row.seen_finished_thought_anchors.insert(a.to_owned());
                }
                row.seen_finished_thoughts.insert(canonical_id.clone());
                row.thoughts.insert(
                    canonical_id.clone(),
                    ThoughtTranslation {
                        loading: false,
                        view: ThoughtViewMode::Translation,
                        language: if reply.language.is_empty() {
                            language.clone()
                        } else {
                            reply.language
                        },
                        source_text: source_text.clone(),
                        translation: Some(reply.translation),
                        agent: Some(reply.agent),
                        model: reply.model,
                        fallback_from: reply.fallback_from,
                        error: None,
                    },
                );
                row.thought_order.retain(|k| k != &canonical_id);
                row.thought_order.push(canonical_id);
                while row.thoughts.len() > MAX_CACHED_THOUGHT_TRANSLATIONS {
                    let Some(pos) = row
                        .thought_order
                        .iter()
                        .position(|k| row.thoughts.get(k).is_some_and(|tr| !tr.loading))
                    else {
                        break;
                    };
                    let evicted = row.thought_order.remove(pos);
                    row.thoughts.remove(&evicted);
                }
                ApplyOutcome::Updated
            }
            PendingOp::Usages { id } => {
                let Ok(reply) = serde_json::from_value::<WireUsagesReply>(value.clone()) else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "usages" {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, None);
                row.usages.loaded = true;
                row.usages.loading = false;
                row.usages.items = reply.items;
                row.usages.rollup = Some(reply.rollup);
                row.usages.error = None;
                row.stale.remove("usages");
                ApplyOutcome::Updated
            }
            PendingOp::ContextEstimates { id } => {
                let Ok(reply) = serde_json::from_value::<WireContextEstimatesReply>(value.clone())
                else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "contextEstimates" {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.estimates.loaded = true;
                row.estimates.loading = false;
                row.estimates.estimates = reply.estimates;
                row.estimates.error = None;
                row.stale.remove("contextEstimates");
                ApplyOutcome::Updated
            }
            PendingOp::SendOriginal { id, entry_id } => {
                let Ok(reply) = serde_json::from_value::<WireSendOriginalReply>(value.clone())
                else {
                    return self.apply_error(op, "request_failed");
                };
                if reply.action != "sendOriginal" || reply.entry_id != *entry_id || !reply.sent {
                    return self.apply_error(op, "request_failed");
                }
                let row = self.entry_mut(*id, Some(&reply.handle));
                row.sending_original.remove(entry_id);
                row.sent_original.insert(entry_id.clone());
                ApplyOutcome::SentOriginal
            }
        }
    }
}

impl PendingOp {
    fn session_id(&self) -> usize {
        match self {
            Self::PageWindow { id, .. }
            | Self::Entry { id, .. }
            | Self::ModelRequestsOverview { id }
            | Self::Outputs { id }
            | Self::Outline { id, .. }
            | Self::OutlineTitles { id }
            | Self::TranslateThought { id, .. }
            | Self::Usages { id }
            | Self::ContextEstimates { id }
            | Self::SendOriginal { id, .. } => *id,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Ignored,
    Updated,
    RequestOutlineTitles(usize),
    AutoTranslateThought {
        id: usize,
        entry_id: String,
        text: String,
    },
    SentOriginal,
    NotifyError(String),
}

impl Workbench {
    fn session_handle_for_insights(&self, id: usize) -> Option<String> {
        let session = self.sessions.get(id)?;
        if !session.session_available() {
            return None;
        }
        session.live.live_handle().map(str::to_owned)
    }

    pub(super) fn family_handles_for(&self, id: usize) -> Vec<(usize, String, String)> {
        let Some(current) = self.sessions.get(id) else {
            return Vec::new();
        };
        let Some(current_key) = current.live.session_key() else {
            return self
                .session_handle_for_insights(id)
                .map(|h| vec![(id, h, current.title.clone())])
                .unwrap_or_default();
        };

        // Walk up to family root without cycling.
        let mut root_key = current_key.to_owned();
        let mut seen_up = BTreeSet::new();
        seen_up.insert(root_key.clone());
        while let Some(idx) = self.session_index_by_key(&root_key) {
            let Some(parent) = self
                .sessions
                .get(idx)
                .and_then(|s| s.live.parent_key())
                .map(str::to_owned)
            else {
                break;
            };
            if !seen_up.insert(parent.clone()) {
                break;
            }
            if self.session_index_by_key(&parent).is_none() {
                break;
            }
            root_key = parent;
        }

        // Collect root + all descendants in stable order.
        let mut visited = BTreeSet::new();
        let mut queue = vec![root_key];
        let mut out = Vec::new();
        while let Some(key) = queue.pop() {
            if !visited.insert(key.clone()) {
                continue;
            }
            if let Some(idx) = self.session_index_by_key(&key)
                && let Some(session) = self.sessions.get(idx)
                && let Some(handle) = session.live.live_handle()
            {
                out.push((idx, handle.to_owned(), session.title.clone()));
            }
            for session in &self.sessions {
                if session.live.parent_key() == Some(key.as_str())
                    && let Some(child_key) = session.live.session_key()
                    && !visited.contains(child_key)
                {
                    queue.push(child_key.to_owned());
                }
            }
        }
        if out.is_empty()
            && let Some(h) = self.session_handle_for_insights(id)
        {
            out.push((id, h, current.title.clone()));
        }
        out
    }

    fn send_insight(
        &mut self,
        id: usize,
        payload: Value,
        op: PendingOp,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(token) = self.send_service("insights", id, payload, cx) else {
            return false;
        };
        self.thread_insights.record_pending(token, op);
        cx.notify();
        true
    }

    pub(crate) fn open_thread_insights(
        &mut self,
        id: usize,
        tab: InsightsTab,
        cx: &mut Context<Self>,
    ) {
        self.thread_insights.open = true;
        self.thread_insights.active_tab = tab;
        self.load_active_insights_tab(id, cx);
        cx.notify();
    }

    pub(crate) fn close_thread_insights(&mut self, cx: &mut Context<Self>) {
        if self.thread_insights.open {
            self.thread_insights.open = false;
            cx.notify();
        }
    }

    pub(crate) fn toggle_thread_insights(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.thread_insights.open {
            self.thread_insights.open = false;
            cx.notify();
        } else {
            self.open_thread_insights(id, self.thread_insights.active_tab, cx);
        }
    }

    pub(crate) fn select_thread_insights_tab(
        &mut self,
        id: usize,
        tab: InsightsTab,
        cx: &mut Context<Self>,
    ) {
        self.thread_insights.open = true;
        self.thread_insights.active_tab = tab;
        self.load_active_insights_tab(id, cx);
        cx.notify();
    }

    fn load_active_insights_tab(&mut self, id: usize, cx: &mut Context<Self>) {
        match self.thread_insights.active_tab {
            InsightsTab::Outline => {
                let auto_titles = self.settings.outline_summaries;
                self.load_thread_outline(id, auto_titles, cx);
            }
            InsightsTab::Entries => {
                let needs_load = self
                    .thread_insights
                    .rows
                    .get(&id)
                    .is_none_or(|r| r.window.entries.is_empty() || r.stale.contains("entries"));
                if needs_load {
                    self.load_latest_window(id, cx);
                }
            }
            InsightsTab::Outputs => {
                self.load_session_outputs(id, cx);
            }
            InsightsTab::Context => {
                self.load_context_estimates(id, cx);
            }
            InsightsTab::Requests => {
                self.load_model_requests_overview(id, cx);
            }
            InsightsTab::Family => {
                self.load_family_usages(id, cx);
            }
        }
    }

    pub(crate) fn load_thread_outline(
        &mut self,
        id: usize,
        auto_titles: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        row.outline.loading = true;
        row.outline.error = None;
        let payload = match handle {
            Some(ref h) => json!({ "action": "outline", "handle": h }),
            None => json!({ "action": "outline" }),
        };
        if !self.send_insight(id, payload, PendingOp::Outline { id, auto_titles }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.outline.loading = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn request_outline_titles(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        if row.outline.titling {
            return false;
        }
        row.outline.titling = true;
        row.outline.error = None;
        let payload = match handle {
            Some(ref h) => json!({ "action": "outlineTitles", "handle": h }),
            None => json!({ "action": "outlineTitles" }),
        };
        if !self.send_insight(id, payload, PendingOp::OutlineTitles { id }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.outline.titling = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn load_latest_window(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        self.load_latest_window_inner(id, false, cx)
    }

    fn poll_latest_window_for_auto_translate(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let busy = self
            .thread_insights
            .rows
            .get(&id)
            .is_some_and(|r| r.auto_sync_inflight || r.window.loading);
        if busy {
            return false;
        }
        self.load_latest_window_inner(id, true, cx)
    }

    fn load_latest_window_inner(
        &mut self,
        id: usize,
        auto_translate_poll: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        if auto_translate_poll {
            row.auto_sync_inflight = true;
        } else {
            row.window.loading = true;
            row.window.error = None;
        }
        let payload = match handle {
            Some(ref h) => json!({ "action": "pageWindow", "handle": h, "latest": true }),
            None => json!({ "action": "pageWindow", "latest": true }),
        };
        if !self.send_insight(
            id,
            payload,
            PendingOp::PageWindow {
                id,
                handle,
                auto_translate_poll,
            },
            cx,
        ) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.window.loading = false;
                r.auto_sync_inflight = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn load_page_window(
        &mut self,
        id: usize,
        before: u64,
        from: Option<u64>,
        entry_id: Option<String>,
        align_turn: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if from.is_none() && entry_id.is_none() {
            return false;
        }
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        row.window.loading = true;
        row.window.error = None;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("pageWindow"));
        if let Some(ref h) = handle {
            payload.insert("handle".into(), json!(h));
        }
        payload.insert("before".into(), json!(before));
        if let Some(pos) = from {
            payload.insert("from".into(), json!(pos));
        }
        if let Some(eid) = entry_id {
            payload.insert("entryId".into(), json!(eid));
        }
        if align_turn {
            payload.insert("alignTurn".into(), json!(true));
        }
        if !self.send_insight(
            id,
            Value::Object(payload),
            PendingOp::PageWindow {
                id,
                handle,
                auto_translate_poll: false,
            },
            cx,
        ) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.window.loading = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn step_window_older(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(older) = self
            .thread_insights
            .rows
            .get(&id)
            .and_then(|r| r.window.older)
        else {
            return false;
        };
        if older == 0 {
            return false;
        }
        let from = older.saturating_sub(DEFAULT_WINDOW_STEP);
        self.load_page_window(id, older, Some(from), None, true, cx)
    }

    pub(crate) fn jump_to_outline_entry(
        &mut self,
        id: usize,
        entry: &OutlineEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .host
            .as_ref()
            .and_then(|host| host.message_index(id, &entry.anchor))
        {
            self.jump_to_message(id, index, window, cx);
            return;
        }
        // Entry is outside the currently loaded thread window: open a bounded
        // `sessions.pageWindow` around its position and switch to the Entries view.
        let before = entry.pos.saturating_add(DEFAULT_WINDOW_STEP);
        self.thread_insights.active_tab = InsightsTab::Entries;
        self.load_page_window(
            id,
            before,
            Some(entry.pos),
            Some(entry.entry_id.clone()),
            true,
            cx,
        );
    }

    pub(crate) fn load_full_entry(
        &mut self,
        id: usize,
        entry_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        row.inspecting_entry = Some(entry_id.clone());
        row.loading_entry = true;
        row.full_entry_error = None;
        let payload = match handle {
            Some(ref h) => json!({ "action": "entry", "handle": h, "entryId": entry_id }),
            None => json!({ "action": "entry", "entryId": entry_id }),
        };
        if !self.send_insight(id, payload, PendingOp::Entry { id, entry_id }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.loading_entry = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn close_full_entry(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.thread_insights.rows.get_mut(&id) {
            row.inspecting_entry = None;
            row.loading_entry = false;
            row.full_entry = None;
            row.full_entry_error = None;
            cx.notify();
        }
    }

    pub(crate) fn current_thought_language(&self) -> String {
        if self.theme.zh {
            "zh-CN".to_owned()
        } else {
            "en".to_owned()
        }
    }

    pub(crate) fn toggle_auto_translate_thoughts(&mut self, cx: &mut Context<Self>) {
        self.settings.auto_translate_thoughts = !self.settings.auto_translate_thoughts;
        self.sync_live_settings(cx);
        cx.notify();
    }

    /// Called from live `Update::Thread` frames (projected from `sessions.patches`) to
    /// detect newly finished thoughts during an active turn and trigger automatic translation
    /// immediately without waiting for an `insights` drawer round-trip or duplicating attempts.
    pub(crate) fn on_live_thread_thoughts_updated(
        &mut self,
        id: usize,
        was_synced: bool,
        in_turn: bool,
        prepended: bool,
        start: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        let Some(thoughts) = self
            .host
            .as_ref()
            .and_then(|host| host.live_thoughts(id, session, start))
        else {
            return false;
        };
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        let Some((anchor, text)) = detect_newly_finished_thought(
            &mut row.seen_finished_thought_anchors,
            &mut row.thread_thoughts_seeded,
            was_synced,
            in_turn,
            prepended,
            thoughts,
        ) else {
            return false;
        };
        if let Some(known_entry_id) = row.thought_anchor_index.get(&anchor).cloned() {
            row.seen_finished_thoughts.insert(known_entry_id.clone());
            return self.on_live_thought_finished(id, known_entry_id, text, cx);
        }
        self.on_live_thought_finished_by_anchor(id, anchor, text, cx)
    }

    fn on_live_thought_finished_by_anchor(
        &mut self,
        id: usize,
        anchor: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings.auto_translate_thoughts || self.live.is_none() || !self.services_ready() {
            return false;
        }
        if text.trim().is_empty() || text.chars().count() > THOUGHT_TRANSLATE_MAX_CHARS {
            return false;
        }
        let lang = self.current_thought_language();
        if !thought_needs_translation(&text, &lang) {
            return false;
        }
        self.translate_thought_request(
            ThoughtTranslateRequest {
                id,
                entry_id: None,
                anchor: Some(anchor),
                text,
                language: Some(lang),
                auto: true,
            },
            cx,
        )
    }

    /// Triggers automatic translation for a thought entry that just finished during a live turn,
    /// enforcing upstream `translateFinishedThought` rules: enabled setting, length bound, script
    /// mismatch with the UI language, single automatic attempt per `(entry_id, language, text)`,
    /// and silent forget on `unavailable`.
    pub(crate) fn on_live_thought_finished(
        &mut self,
        id: usize,
        entry_id: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings.auto_translate_thoughts || self.live.is_none() || !self.services_ready() {
            return false;
        }
        if text.trim().is_empty() || text.chars().count() > THOUGHT_TRANSLATE_MAX_CHARS {
            return false;
        }
        let lang = self.current_thought_language();
        if !thought_needs_translation(&text, &lang) {
            return false;
        }
        self.translate_thought(id, entry_id, text, Some(lang), true, cx)
    }

    pub(crate) fn translate_thought(
        &mut self,
        id: usize,
        entry_id: String,
        text: String,
        language: Option<String>,
        auto: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.translate_thought_request(
            ThoughtTranslateRequest {
                id,
                entry_id: Some(entry_id),
                anchor: None,
                text,
                language,
                auto,
            },
            cx,
        )
    }

    fn translate_thought_request(
        &mut self,
        req: ThoughtTranslateRequest,
        cx: &mut Context<Self>,
    ) -> bool {
        let ThoughtTranslateRequest {
            id,
            entry_id,
            anchor,
            text,
            language,
            auto,
        } = req;
        let Some(key) = entry_id.clone().or_else(|| anchor.clone()) else {
            return false;
        };
        let lang = language.unwrap_or_else(|| self.current_thought_language());
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        if let Some(existing) = row.thoughts.get_mut(&key)
            && existing.matches(&text, &lang)
        {
            if existing.translation.is_some() && !existing.loading {
                existing.view = ThoughtViewMode::Translation;
                cx.notify();
                return true;
            }
            if existing.loading {
                return true;
            }
            // Automatic translation tries at most once; after a failure only manual click retries.
            if auto {
                return false;
            }
        }
        row.thoughts.insert(
            key.clone(),
            ThoughtTranslation {
                loading: true,
                view: ThoughtViewMode::Original,
                language: lang.clone(),
                source_text: text.clone(),
                translation: None,
                agent: None,
                model: None,
                fallback_from: None,
                error: None,
            },
        );
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("translateThought"));
        if let Some(ref h) = handle {
            payload.insert("handle".into(), json!(h));
        }
        if let Some(ref eid) = entry_id {
            payload.insert("entryId".into(), json!(eid));
        }
        if let Some(ref anc) = anchor {
            payload.insert("anchor".into(), json!(anc));
        }
        if !text.trim().is_empty() {
            payload.insert("text".into(), json!(text));
        }
        payload.insert("language".into(), json!(lang));
        if auto {
            payload.insert("auto".into(), json!(true));
        }
        if !self.send_insight(
            id,
            Value::Object(payload),
            PendingOp::TranslateThought {
                id,
                key: key.clone(),
                entry_id,
                anchor,
                language: lang,
                source_text: text,
                auto,
            },
            cx,
        ) {
            if let Some(tr) = self
                .thread_insights
                .rows
                .get_mut(&id)
                .and_then(|r| r.thoughts.get_mut(&key))
            {
                tr.loading = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn set_thought_view(
        &mut self,
        id: usize,
        entry_id: &str,
        view: ThoughtViewMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(tr) = self
            .thread_insights
            .rows
            .get_mut(&id)
            .and_then(|r| r.thoughts.get_mut(entry_id))
            && tr.translation.is_some()
            && tr.view != view
        {
            tr.view = view;
            cx.notify();
        }
    }

    pub(crate) fn toggle_rewritten_diff(
        &mut self,
        id: usize,
        entry_id: &str,
        cx: &mut Context<Self>,
    ) {
        let row = self.thread_insights.entry_mut(id, None);
        if !row.expanded_rewritten.remove(entry_id) {
            row.expanded_rewritten.insert(entry_id.to_owned());
        }
        cx.notify();
    }

    pub(crate) fn send_original_message(
        &mut self,
        id: usize,
        entry_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        if row.sending_original.contains(&entry_id) {
            return false;
        }
        row.sending_original.insert(entry_id.clone());
        let payload = match handle {
            Some(ref h) => json!({ "action": "sendOriginal", "handle": h, "entryId": entry_id }),
            None => json!({ "action": "sendOriginal", "entryId": entry_id }),
        };
        if !self.send_insight(
            id,
            payload,
            PendingOp::SendOriginal {
                id,
                entry_id: entry_id.clone(),
            },
            cx,
        ) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.sending_original.remove(&entry_id);
            }
            return false;
        }
        true
    }

    pub(crate) fn load_session_outputs(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        row.outputs.loading = true;
        row.outputs.error = None;
        let payload = match handle {
            Some(ref h) => json!({ "action": "outputs", "handle": h }),
            None => json!({ "action": "outputs" }),
        };
        if !self.send_insight(id, payload, PendingOp::Outputs { id }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.outputs.loading = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn load_model_requests_overview(
        &mut self,
        id: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        row.overview.loading = true;
        row.overview.error = None;
        let payload = match handle {
            Some(ref h) => json!({ "action": "modelRequestsOverview", "handle": h }),
            None => json!({ "action": "modelRequestsOverview" }),
        };
        if !self.send_insight(id, payload, PendingOp::ModelRequestsOverview { id }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.overview.loading = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn load_context_estimates(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let handle = self.session_handle_for_insights(id);
        let row = self.thread_insights.entry_mut(id, handle.as_deref());
        row.estimates.loading = true;
        row.estimates.error = None;
        let payload = match handle {
            Some(ref h) => json!({ "action": "contextEstimates", "handle": h }),
            None => json!({ "action": "contextEstimates" }),
        };
        if !self.send_insight(id, payload, PendingOp::ContextEstimates { id }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.estimates.loading = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn load_family_usages(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let family = self.family_handles_for(id);
        let handles: Vec<String> = family.into_iter().map(|(_, h, _)| h).collect();
        let row = self.thread_insights.entry_mut(id, None);
        row.usages.loading = true;
        row.usages.error = None;
        let payload = if handles.is_empty() {
            json!({ "action": "usages" })
        } else {
            json!({ "action": "usages", "handles": handles })
        };
        if !self.send_insight(id, payload, PendingOp::Usages { id }, cx) {
            if let Some(r) = self.thread_insights.rows.get_mut(&id) {
                r.usages.loading = false;
            }
            return false;
        }
        true
    }

    /// Receives replies and live push events for the `insights` desktop service
    /// channel. Returns `true` when the frame was handled by `self.thread_insights`.
    pub(crate) fn receive_thread_insights(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            if id == 0
                && let Ok(data) = result
                && let Some(event) = data["event"].as_str()
            {
                let Some(handle) = data["handle"].as_str() else {
                    return false;
                };
                if event == "cleared" {
                    if let Some(row_id) = self.session_index_by_handle(handle) {
                        self.thread_insights.drop_session(row_id);
                        cx.notify();
                    }
                    return true;
                }
                if event == "stale" {
                    let kinds: Vec<String> = data["kinds"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(row_id) = self.session_index_by_handle(handle) {
                        self.thread_insights.apply_stale(row_id, &kinds);
                        if self.thread_insights.open && row_id == self.active {
                            self.refresh_stale_active_tab(row_id, &kinds, cx);
                        }
                        let tracked_via_thread = self
                            .thread_insights
                            .rows
                            .get(&row_id)
                            .is_some_and(|r| r.thread_thoughts_seeded);
                        if !tracked_via_thread
                            && self.settings.auto_translate_thoughts
                            && kinds.iter().any(|k| k == "entries")
                            && self
                                .sessions
                                .get(row_id)
                                .is_some_and(|s| s.running || s.waiting)
                        {
                            self.poll_latest_window_for_auto_translate(row_id, cx);
                        }
                        cx.notify();
                    }
                    return true;
                }
            }
            return false;
        }

        let Some(op) = self.thread_insights.take_pending(token) else {
            return false;
        };
        let outcome = self.thread_insights.apply_reply(&op, result);
        match outcome {
            ApplyOutcome::Ignored => return true,
            ApplyOutcome::Updated => {}
            ApplyOutcome::RequestOutlineTitles(target_id) => {
                if self.settings.outline_summaries {
                    self.request_outline_titles(target_id, cx);
                }
            }
            ApplyOutcome::AutoTranslateThought { id, entry_id, text } => {
                self.on_live_thought_finished(id, entry_id, text, cx);
            }
            ApplyOutcome::SentOriginal => {
                self.notice(
                    self.theme
                        .tr("Sent your original message.", "已按原消息重新发送。"),
                    cx,
                );
            }
            ApplyOutcome::NotifyError(code) => {
                let msg = live::label(&code, self.theme);
                self.notice(msg, cx);
            }
        }
        cx.notify();
        true
    }

    fn refresh_stale_active_tab(&mut self, id: usize, kinds: &[String], cx: &mut Context<Self>) {
        let has = |k: &str| kinds.iter().any(|item| item == k);
        match self.thread_insights.active_tab {
            InsightsTab::Outline if has("outline") => {
                let loading = self
                    .thread_insights
                    .rows
                    .get(&id)
                    .is_some_and(|r| r.outline.loading);
                if !loading {
                    self.load_thread_outline(id, false, cx);
                }
            }
            InsightsTab::Outputs if has("outputs") => {
                let loading = self
                    .thread_insights
                    .rows
                    .get(&id)
                    .is_some_and(|r| r.outputs.loading);
                if !loading {
                    self.load_session_outputs(id, cx);
                }
            }
            InsightsTab::Requests if has("modelRequestsOverview") => {
                let loading = self
                    .thread_insights
                    .rows
                    .get(&id)
                    .is_some_and(|r| r.overview.loading);
                if !loading {
                    self.load_model_requests_overview(id, cx);
                }
            }
            InsightsTab::Context if has("contextEstimates") => {
                let loading = self
                    .thread_insights
                    .rows
                    .get(&id)
                    .is_some_and(|r| r.estimates.loading);
                if !loading {
                    self.load_context_estimates(id, cx);
                }
            }
            InsightsTab::Family if has("usages") => {
                let loading = self
                    .thread_insights
                    .rows
                    .get(&id)
                    .is_some_and(|r| r.usages.loading);
                if !loading {
                    self.load_family_usages(id, cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{DiffOp, word_diff};

    #[test]
    fn outline_and_outline_titles_apply_and_merge_titles() {
        let mut state = State::default();
        let op = PendingOp::Outline {
            id: 0,
            auto_titles: true,
        };
        let reply = json!({
            "action": "outline",
            "handle": "h-root",
            "entries": [
                { "pos": 0, "entryId": "u-1", "anchor": "a1", "text": "Fix bug", "title": null }
            ],
            "truncated": false
        });
        assert_eq!(
            state.apply_reply(&op, &Ok(reply)),
            ApplyOutcome::RequestOutlineTitles(0)
        );
        let title_op = PendingOp::OutlineTitles { id: 0 };
        let titles_reply = json!({
            "action": "outlineTitles",
            "handle": "h-root",
            "titles": [{ "pos": 0, "title": "Bug fix plan", "anchor": "a1" }]
        });
        assert_eq!(
            state.apply_reply(&title_op, &Ok(titles_reply)),
            ApplyOutcome::Updated
        );
        let row = state.row(0).unwrap();
        assert_eq!(
            row.outline.entries[0].title.as_deref(),
            Some("Bug fix plan")
        );
    }

    #[test]
    fn page_window_entry_thought_and_send_original_lifecycle() {
        let mut state = State::default();
        let win_op = PendingOp::PageWindow {
            id: 2,
            handle: Some("h-2".into()),
            auto_translate_poll: false,
        };
        let win_reply = json!({
            "action": "pageWindow",
            "handle": "h-2",
            "entries": [
                {
                    "entryId": "u-1",
                    "anchor": "anc-u1",
                    "kind": "user",
                    "text": "Rewritten prompt",
                    "hasDigest": false,
                    "translatable": false,
                    "rewritten": {
                        "by": [{ "pluginId": "p1", "plugin": "Helper" }],
                        "original": "Original prompt",
                        "sentText": "Rewritten prompt"
                    }
                },
                {
                    "entryId": "th-1",
                    "anchor": "anc-th1",
                    "kind": "thought",
                    "text": "Check cache",
                    "hasDigest": false,
                    "translatable": true
                }
            ],
            "older": 10,
            "newer": null,
            "truncated": false
        });
        assert_eq!(
            state.apply_reply(&win_op, &Ok(win_reply)),
            ApplyOutcome::Updated
        );
        assert_eq!(state.row(2).unwrap().window.entries.len(), 2);

        // Full entry inspection.
        let row = state.entry_mut(2, Some("h-2"));
        row.inspecting_entry = Some("tool-1".into());
        row.loading_entry = true;
        let entry_op = PendingOp::Entry {
            id: 2,
            entry_id: "tool-1".into(),
        };
        let entry_reply = json!({
            "action": "entry",
            "handle": "h-2",
            "entry": {
                "entryId": "tool-1",
                "anchor": "anc-t1",
                "kind": "tool",
                "text": "Patched file",
                "title": "Edit",
                "hasDigest": false,
                "translatable": false,
                "contentItems": [{ "kind": "markdown", "text": "ok", "truncated": false }],
                "locations": [{ "path": "src/main.rs", "line": 42 }],
                "truncated": false
            }
        });
        assert_eq!(
            state.apply_reply(&entry_op, &Ok(entry_reply)),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state.row(2).unwrap().full_entry.as_ref().unwrap().entry_id,
            "tool-1"
        );

        // Thought translation.
        let tr_op = PendingOp::TranslateThought {
            id: 2,
            key: "th-1".into(),
            entry_id: Some("th-1".into()),
            anchor: None,
            language: "zh-CN".into(),
            source_text: "Check cache".into(),
            auto: false,
        };
        let tr_reply = json!({
            "action": "translateThought",
            "handle": "h-2",
            "entryId": "th-1",
            "anchor": "anc-th1",
            "language": "zh-CN",
            "translation": "检查缓存",
            "agent": "claude-code",
            "model": "claude-haiku-4-5",
            "fallbackFrom": null,
            "cached": false
        });
        assert_eq!(
            state.apply_reply(&tr_op, &Ok(tr_reply)),
            ApplyOutcome::Updated
        );
        let tr = state.row(2).unwrap().thoughts.get("th-1").unwrap();
        assert_eq!(tr.view, ThoughtViewMode::Translation);
        assert_eq!(tr.translation.as_deref(), Some("检查缓存"));

        // Send original.
        let send_op = PendingOp::SendOriginal {
            id: 2,
            entry_id: "u-1".into(),
        };
        let send_reply = json!({
            "action": "sendOriginal",
            "handle": "h-2",
            "entryId": "u-1",
            "anchor": "anc-u1",
            "sent": true
        });
        assert_eq!(
            state.apply_reply(&send_op, &Ok(send_reply)),
            ApplyOutcome::SentOriginal
        );
        assert!(state.row(2).unwrap().sent_original.contains("u-1"));
    }

    #[test]
    fn overview_outputs_estimates_and_usages_parse_cleanly() {
        let mut state = State::default();
        assert_eq!(
            state.apply_reply(
                &PendingOp::ModelRequestsOverview { id: 0 },
                &Ok(json!({
                    "action": "modelRequestsOverview",
                    "handle": "h-0",
                    "available": true,
                    "overview": {
                        "source": "claude",
                        "requests": 4,
                        "costUsd": 0.08,
                        "tokens": { "input": 500, "cacheRead": 10000, "cacheWrite": 200, "cacheWrite1h": 100, "output": 300, "reasoning": 50 },
                        "system": { "kind": "system", "blocks": [{ "preview": "sys", "chars": 200 }], "groups": [{ "kind": "mcp", "name": "kettu", "tools": ["read"] }], "toolCount": 1, "changes": [] },
                        "turnCount": 2
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state.apply_reply(
                &PendingOp::Outputs { id: 0 },
                &Ok(json!({
                    "action": "outputs",
                    "handle": "h-0",
                    "outputs": {
                        "artifacts": [{ "id": "a1", "title": "Spec" }],
                        "references": ["https://github.com/org/repo/pull/1"],
                        "reply": "Finished.",
                        "turnMs": 2300,
                        "plan": [{ "content": "Ship", "priority": "high", "status": "completed" }],
                        "turnStartedAt": null
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state.apply_reply(
                &PendingOp::ContextEstimates { id: 0 },
                &Ok(json!({
                    "action": "contextEstimates",
                    "handle": "h-0",
                    "estimates": {
                        "skills": [{ "name": "review", "tokens": 420 }],
                        "mcpServers": [{ "name": "kettu", "tokens": 900 }]
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state.apply_reply(
                &PendingOp::Usages { id: 0 },
                &Ok(json!({
                    "action": "usages",
                    "items": [{ "handle": "h-0", "usage": null }],
                    "rollup": {
                        "memberCount": 1,
                        "tokensKnown": 0,
                        "tokensMissing": 1,
                        "tokensPartial": false,
                        "totalTokens": null,
                        "inputTokens": null,
                        "outputTokens": null,
                        "cacheReadTokens": null,
                        "cacheWriteTokens": null,
                        "costKnown": 0,
                        "costMissing": 1,
                        "costPartial": false,
                        "costs": []
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        let row = state.row(0).unwrap();
        assert_eq!(row.overview.overview.as_ref().unwrap().requests, Some(4));
        assert_eq!(row.outputs.outputs.as_ref().unwrap().artifacts.len(), 1);
        assert_eq!(
            row.estimates
                .estimates
                .as_ref()
                .unwrap()
                .skills
                .as_ref()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(row.usages.rollup.as_ref().unwrap().member_count, 1);

        // Stale + disconnect + drop lifecycle.
        state.apply_stale(0, &["outputs".into()]);
        assert!(state.row(0).unwrap().stale.contains("outputs"));
        state.disconnect();
        assert!(!state.row(0).unwrap().outputs.loading);
        state.drop_session(0);
        assert!(state.row(0).is_none());
    }

    #[test]
    fn word_diff_handles_ascii_and_cjk() {
        let parts = word_diff("检查上下文", "检查并验证上下文");
        assert!(
            parts
                .iter()
                .any(|p| p.op == DiffOp::Added && p.text.contains("并验证"))
        );
        let same = word_diff("hello world", "hello world");
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].op, DiffOp::Equal);
    }

    #[test]
    fn thought_script_and_translation_rules_match_upstream() {
        use model::{
            ThoughtScript, format_thought_attribution, thought_needs_translation, thought_script,
        };

        assert_eq!(
            thought_script("Let us check the session cache before editing the file."),
            Some(ThoughtScript::Latin)
        );
        assert_eq!(
            thought_script("我们先检查一下会话缓存和配置文件是否一致。"),
            Some(ThoughtScript::Zh)
        );
        assert_eq!(
            thought_script("まずはセッションのキャッシュを確認してから進めます。"),
            Some(ThoughtScript::Ja)
        );
        assert_eq!(
            thought_script("먼저 세션 캐시와 설정 파일이 일치하는지 확인하겠습니다."),
            Some(ThoughtScript::Ko)
        );
        // Short snippets, code blocks and camelCase identifiers are skipped.
        assert_eq!(thought_script("ok done"), None);
        assert_eq!(
            thought_script("```ts\nconst myFunctionName = checkCacheState(sessionId)\n```"),
            None
        );
        assert_eq!(
            thought_script("checkCacheState parseEntryId loadFullEntry updateSessionState"),
            None
        );

        assert!(thought_needs_translation(
            "Let us check the session cache before editing the file.",
            "zh-CN"
        ));
        assert!(!thought_needs_translation(
            "Let us check the session cache before editing the file.",
            "en"
        ));
        // French shares Latin script with English so English UI leaves it alone.
        assert!(!thought_needs_translation(
            "Nous devons verifier le cache de session avant de modifier.",
            "en"
        ));
        assert!(thought_needs_translation(
            "我们先检查一下会话缓存和配置文件是否一致。",
            "en-US"
        ));
        assert!(!thought_needs_translation(
            "我们先检查一下会话缓存和配置文件是否一致。",
            "zh-CN"
        ));

        // Attribution deduplicates identical agent/model and formats fallbacks.
        assert_eq!(
            format_thought_attribution(Some("Codex"), Some("codex"), None, false).as_deref(),
            Some("Translated by Codex")
        );
        assert_eq!(
            format_thought_attribution(Some("Claude"), Some("haiku"), Some("codex"), true)
                .as_deref(),
            Some("由 Claude · haiku 翻译（自 codex 回退）")
        );
    }

    #[test]
    fn auto_translate_poll_skips_history_and_handles_unavailable_silently() {
        let mut state = State::default();
        // Initial load seeds baseline without triggering bulk translation.
        let seed = state.apply_reply(
            &PendingOp::PageWindow {
                id: 1,
                handle: Some("h-1".into()),
                auto_translate_poll: true,
            },
            &Ok(json!({
                "action": "pageWindow",
                "handle": "h-1",
                "entries": [
                    {
                        "entryId": "th-old",
                        "anchor": "a0",
                        "kind": "thought",
                        "text": "Earlier thought from before the window opened.",
                        "hasDigest": false,
                        "translatable": true,
                        "streaming": false
                    }
                ],
                "older": null,
                "newer": null,
                "truncated": false
            })),
        );
        assert_eq!(seed, ApplyOutcome::Updated);

        // Next poll with two newly finished thoughts only triggers the newest one.
        let live = state.apply_reply(
            &PendingOp::PageWindow {
                id: 1,
                handle: Some("h-1".into()),
                auto_translate_poll: true,
            },
            &Ok(json!({
                "action": "pageWindow",
                "handle": "h-1",
                "entries": [
                    {
                        "entryId": "th-old",
                        "anchor": "a0",
                        "kind": "thought",
                        "text": "Earlier thought from before the window opened.",
                        "hasDigest": false,
                        "translatable": true,
                        "streaming": false
                    },
                    {
                        "entryId": "th-mid",
                        "anchor": "a1",
                        "kind": "thought",
                        "text": "First newly completed thought during this turn.",
                        "hasDigest": false,
                        "translatable": true,
                        "streaming": false
                    },
                    {
                        "entryId": "th-new",
                        "anchor": "a2",
                        "kind": "thought",
                        "text": "Newest completed thought during this running turn.",
                        "hasDigest": false,
                        "translatable": true,
                        "streaming": false
                    }
                ],
                "older": null,
                "newer": null,
                "truncated": false
            })),
        );
        assert_eq!(
            live,
            ApplyOutcome::AutoTranslateThought {
                id: 1,
                entry_id: "th-new".into(),
                text: "Newest completed thought during this running turn.".into(),
            }
        );

        // Auto translation unavailable forgets the record so no inline error spams every thought.
        let row = state.entry_mut(1, Some("h-1"));
        row.thoughts.insert(
            "th-new".into(),
            ThoughtTranslation {
                loading: true,
                language: "zh-CN".into(),
                source_text: "Newest completed thought during this running turn.".into(),
                ..Default::default()
            },
        );
        let auto_err = state.apply_reply(
            &PendingOp::TranslateThought {
                id: 1,
                key: "th-new".into(),
                entry_id: Some("th-new".into()),
                anchor: None,
                language: "zh-CN".into(),
                source_text: "Newest completed thought during this running turn.".into(),
                auto: true,
            },
            &Err("unavailable".into()),
        );
        assert_eq!(auto_err, ApplyOutcome::Updated);
        assert!(!state.row(1).unwrap().thoughts.contains_key("th-new"));

        // Manual translation failure keeps error visible for retry.
        let row = state.entry_mut(1, Some("h-1"));
        row.thoughts.insert(
            "th-new".into(),
            ThoughtTranslation {
                loading: true,
                language: "zh-CN".into(),
                source_text: "Newest completed thought during this running turn.".into(),
                ..Default::default()
            },
        );
        let manual_err = state.apply_reply(
            &PendingOp::TranslateThought {
                id: 1,
                key: "th-new".into(),
                entry_id: Some("th-new".into()),
                anchor: None,
                language: "zh-CN".into(),
                source_text: "Newest completed thought during this running turn.".into(),
                auto: false,
            },
            &Err("unavailable".into()),
        );
        assert_eq!(manual_err, ApplyOutcome::Updated);
        assert_eq!(
            state
                .row(1)
                .unwrap()
                .thoughts
                .get("th-new")
                .and_then(|t| t.error.as_deref()),
            Some("unavailable")
        );
    }

    #[test]
    fn thread_patch_anchor_translation_migrates_to_entry_id_and_deduplicates_page_window() {
        let mut seen = BTreeSet::new();
        let mut seeded = false;
        // Initial load seeds baseline without triggering history translation.
        assert_eq!(
            detect_newly_finished_thought(
                &mut seen,
                &mut seeded,
                false,
                false,
                false,
                [("anc-old", "Earlier thought.", true)],
            ),
            None
        );
        // Streaming thought (finished == false) does not fire yet.
        assert_eq!(
            detect_newly_finished_thought(
                &mut seen,
                &mut seeded,
                true,
                true,
                false,
                [
                    ("anc-old", "Earlier thought.", true),
                    ("anc-live", "Streaming thought...", false),
                ],
            ),
            None
        );
        // When two thoughts finish in one live patch batch, only the newest fires.
        assert_eq!(
            detect_newly_finished_thought(
                &mut seen,
                &mut seeded,
                true,
                true,
                false,
                [
                    ("anc-old", "Earlier thought.", true),
                    ("anc-live", "First finished thought.", true),
                    ("anc-latest", "Newest finished thought.", true),
                    ("anc-latest", "Duplicate anchor.", true),
                    ("anc-empty", "  ", true),
                ],
            ),
            Some(("anc-latest".into(), "Newest finished thought.".into()))
        );
        assert!(seen.contains("anc-live") && seen.contains("anc-empty"));
        // Finishing outside a turn records the anchor without scheduling a later translation.
        assert_eq!(
            detect_newly_finished_thought(
                &mut seen,
                &mut seeded,
                true,
                false,
                false,
                [("anc-idle", "While idle.", true)],
            ),
            None
        );
        assert!(seen.contains("anc-idle"));
        // Re-delivering the same anchors never fires again.
        assert_eq!(
            detect_newly_finished_thought(
                &mut seen,
                &mut seeded,
                true,
                true,
                false,
                [
                    ("anc-latest", "Newest finished thought.", true),
                    ("anc-idle", "While idle.", true),
                ],
            ),
            None
        );

        // Anchor-keyed auto-translation migrates cleanly to canonical entryId and prevents
        // a later pageWindow poll from triggering a duplicate translation.
        let mut state = State::default();
        let row = state.entry_mut(3, Some("h-3"));
        row.thought_snapshot_seeded = true;
        row.thoughts.insert(
            "anc-latest".into(),
            ThoughtTranslation {
                loading: true,
                language: "zh-CN".into(),
                source_text: "Newest finished thought.".into(),
                ..Default::default()
            },
        );
        let applied = state.apply_reply(
            &PendingOp::TranslateThought {
                id: 3,
                key: "anc-latest".into(),
                entry_id: None,
                anchor: Some("anc-latest".into()),
                language: "zh-CN".into(),
                source_text: "Newest finished thought.".into(),
                auto: true,
            },
            &Ok(json!({
                "action": "translateThought",
                "handle": "h-3",
                "entryId": "th-42",
                "anchor": "anc-latest",
                "language": "zh-CN",
                "translation": "最新完成的思考。",
                "agent": "codex",
                "model": "gpt-5-mini",
                "fallbackFrom": null
            })),
        );
        assert_eq!(applied, ApplyOutcome::Updated);
        let row = state.row(3).unwrap();
        assert!(!row.thoughts.contains_key("anc-latest"));
        assert_eq!(
            row.thoughts
                .get("th-42")
                .and_then(|t| t.translation.as_deref()),
            Some("最新完成的思考。")
        );
        assert_eq!(
            row.thought_anchor_index
                .get("anc-latest")
                .map(String::as_str),
            Some("th-42")
        );

        // Subsequent pageWindow containing th-42 / anc-latest must not trigger duplicate auto-translate.
        let poll = state.apply_reply(
            &PendingOp::PageWindow {
                id: 3,
                handle: Some("h-3".into()),
                auto_translate_poll: true,
            },
            &Ok(json!({
                "action": "pageWindow",
                "handle": "h-3",
                "entries": [{
                    "entryId": "th-42",
                    "anchor": "anc-latest",
                    "kind": "thought",
                    "text": "Newest finished thought.",
                    "hasDigest": false,
                    "translatable": true,
                    "streaming": false
                }],
                "older": null,
                "newer": null,
                "truncated": false
            })),
        );
        assert_eq!(poll, ApplyOutcome::Updated);
    }
}
