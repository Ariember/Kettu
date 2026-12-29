//! Content-slot bridge for plugin views (`views.slotRun`, `views.slotItems`, and contextual
//! `open_plugin_slot_view`) across workbench surfaces (composer, sidebar, board, status bar,
//! tool cards, file previews, code fences, and cards).

use std::{collections::BTreeMap, ops::Range, time::Duration};

use gpui::{Context, Window};
use serde_json::{Map, Value, json};

use super::{
    LoadedViewState, ViewEntry,
    model::{
        PluginViewError, WirePluginSurface, WireSlotItem, WireSlotItemsPayload,
        WireSlotItemsResponse, WireViewsActionResponse, action_error_text,
    },
};
use crate::{
    Page, Workbench,
    market_live::{now_unix_ms, slots::Entry},
};

/// Upper bound of text sent in `text` / `draft` slot subjects (`PLUGIN_SLOT_LIMITS.text`).
const MAX_SLOT_TEXT_CHARS: usize = 150_000;
/// Upper bound of code sent in `code.fence` view subjects (`PLUGIN_CODE_CHARS`).
const MAX_CODE_CHARS: usize = 200_000;
/// Minimum/maximum refresh interval for slot items (`PLUGIN_ITEM_LIMITS.refreshLeast/refreshMost`).
const MIN_ITEM_REFRESH_SECS: u64 = 15;
const MAX_ITEM_REFRESH_SECS: u64 = 86_400;
/// Backoff before retrying a failed slot-items fetch automatically.
const FAILED_ITEM_RETRY_MS: u64 = 30_000;

/// All four official `holds: 'item'` content slots from `src/shared/plugin-slots.ts`.
pub(super) const ALL_ITEM_SLOTS: [&str; 4] = [
    "statusbar.item",
    "board.status",
    "tray.widget",
    "island.item",
];

/// Returns whether a slot holds short live item rows (`slotHolds(slot) === 'item'`).
pub(super) fn is_item_slot(slot: &str) -> bool {
    matches!(
        slot,
        "statusbar.item" | "board.status" | "tray.widget" | "island.item"
    )
}

/// Returns whether an item slot is scoped per-session rather than window-wide.
pub(super) fn is_session_scoped_item_slot(slot: &str) -> bool {
    matches!(slot, "statusbar.item" | "board.status")
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SlotItemsKey {
    pub(super) plugin_id: String,
    pub(super) entry_id: String,
    pub(super) session_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SlotItemsCacheEntry {
    pub(super) items: Vec<WireSlotItem>,
    pub(super) raw_items: Vec<Value>,
    pub(super) refresh_after_ms: Option<u64>,
    pub(super) invalidated: bool,
}

#[derive(Clone, Debug)]
pub(super) struct DraftAnchor {
    pub(super) session_ix: usize,
    pub(super) session_key: Option<String>,
    pub(super) baseline_draft: String,
    pub(super) selection: Range<usize>,
}

#[derive(Clone, Debug)]
pub(super) struct PendingSlotRun {
    pub(super) plugin_id: String,
    pub(super) entry_id: String,
    pub(super) label: String,
    pub(super) session_id: Option<String>,
    pub(super) draft_anchor: Option<DraftAnchor>,
    pub(super) is_item_click: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PendingSlotItems {
    pub(super) key: SlotItemsKey,
    pub(super) seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DraftEditOutcome {
    Noop,
    Apply { text: String, caret: usize },
    Composing,
    Drifted,
}

fn clamp_utf8_boundary(text: &str, offset: usize) -> usize {
    let mut pos = offset.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

/// Clamps a UTF-8 byte selection range to valid character boundaries so multi-byte CJK
/// characters and emoji (including ZWJ sequences) are never split.
pub(super) fn clamp_utf8_selection(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_utf8_boundary(text, range.start);
    let end = clamp_utf8_boundary(text, range.end);
    if start > end { end..end } else { start..end }
}

/// Applies a plugin's `insert` / `replace` draft response following the captured caret/selection
/// (matching upstream `draft-place.ts`), refusing to overwrite during IME composition or after
/// draft drift.
pub(super) fn apply_slot_draft_edit(
    baseline: &str,
    current: &str,
    selection: Range<usize>,
    is_composing: bool,
    insert: Option<&str>,
    replace: Option<&str>,
) -> DraftEditOutcome {
    if insert.is_none() && replace.is_none() {
        return DraftEditOutcome::Noop;
    }
    if is_composing {
        return DraftEditOutcome::Composing;
    }
    if current != baseline {
        return DraftEditOutcome::Drifted;
    }
    match (replace, insert) {
        (Some(rep), None) => {
            let text = rep.to_owned();
            let caret = text.len();
            DraftEditOutcome::Apply { text, caret }
        }
        (None, Some(ins)) => {
            let sel = clamp_utf8_selection(current, selection);
            let mut text = String::with_capacity(current.len() - (sel.end - sel.start) + ins.len());
            text.push_str(&current[..sel.start]);
            text.push_str(ins);
            text.push_str(&current[sel.end..]);
            let caret = sel.start + ins.len();
            DraftEditOutcome::Apply { text, caret }
        }
        (Some(rep), Some(ins)) => {
            let mut text = String::with_capacity(rep.len() + ins.len());
            text.push_str(rep);
            text.push_str(ins);
            let caret = text.len();
            DraftEditOutcome::Apply { text, caret }
        }
        (None, None) => DraftEditOutcome::Noop,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NormalizedSlotRun {
    pub(super) subject: Value,
    pub(super) session_id: Option<String>,
    pub(super) is_draft_target: bool,
    pub(super) is_item_click: bool,
}

fn clamp_slot_text(raw: &str) -> (String, bool) {
    if raw.chars().count() <= MAX_SLOT_TEXT_CHARS {
        return (raw.to_owned(), false);
    }
    let truncated: String = raw.chars().take(MAX_SLOT_TEXT_CHARS).collect();
    (truncated, true)
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Normalizes a workbench `subject` JSON value into a wire-valid `PluginSlotSubject` and
/// resolves its `sessionId`, draft-target flag, and item-click flag.
pub(super) fn normalize_slot_run_subject(
    raw: Value,
    active_session_id: Option<&str>,
    current_draft: Option<&str>,
) -> NormalizedSlotRun {
    let fallback_sid = active_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let Some(mut obj) = raw.as_object().cloned() else {
        return NormalizedSlotRun {
            subject: json!({ "kind": "window" }),
            session_id: fallback_sid,
            is_draft_target: false,
            is_item_click: false,
        };
    };

    let explicit_sid = non_empty_str(obj.remove("sessionId").as_ref())
        .or_else(|| non_empty_str(obj.remove("session_id").as_ref()));
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("window")
        .to_owned();

    match kind.as_str() {
        "draft" => {
            let source_text = obj
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| current_draft.unwrap_or_default().to_owned());
            let was_cut = obj.get("cut").and_then(Value::as_bool).unwrap_or(false);
            let (text, clamped) = clamp_slot_text(&source_text);
            let mut out = Map::new();
            out.insert("kind".to_owned(), Value::String("draft".to_owned()));
            out.insert("text".to_owned(), Value::String(text));
            if was_cut || clamped {
                out.insert("cut".to_owned(), Value::Bool(true));
            }
            let session_id = explicit_sid.or(fallback_sid);
            if session_id.is_none()
                && let Some(project) = obj.get("projectPath").and_then(Value::as_str)
                && !project.trim().is_empty()
            {
                out.insert("projectPath".to_owned(), Value::String(project.to_owned()));
            }
            NormalizedSlotRun {
                subject: Value::Object(out),
                session_id,
                is_draft_target: true,
                is_item_click: false,
            }
        }
        "text" => {
            let source_text = obj
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let was_cut = obj.get("cut").and_then(Value::as_bool).unwrap_or(false);
            let (text, clamped) = clamp_slot_text(&source_text);
            let mut out = Map::new();
            out.insert("kind".to_owned(), Value::String("text".to_owned()));
            out.insert("text".to_owned(), Value::String(text));
            if was_cut || clamped {
                out.insert("cut".to_owned(), Value::Bool(true));
            }
            NormalizedSlotRun {
                subject: Value::Object(out),
                session_id: explicit_sid.or(fallback_sid),
                is_draft_target: false,
                is_item_click: false,
            }
        }
        "session" => {
            let subject_sid = non_empty_str(obj.get("id"));
            let resolved_sid = subject_sid.clone().or(explicit_sid).or(fallback_sid);
            let subject = if let Some(sid) = resolved_sid.as_ref() {
                json!({ "kind": "session", "id": sid })
            } else {
                json!({ "kind": "window" })
            };
            NormalizedSlotRun {
                subject,
                session_id: resolved_sid,
                is_draft_target: false,
                is_item_click: false,
            }
        }
        "item" => {
            let item_id = non_empty_str(obj.get("id"));
            let subject = match item_id {
                Some(id) => json!({ "kind": "item", "id": id }),
                None => json!({ "kind": "item" }),
            };
            NormalizedSlotRun {
                subject,
                session_id: explicit_sid.or(fallback_sid),
                is_draft_target: false,
                is_item_click: true,
            }
        }
        "result" | "artifact" => {
            let subject = match non_empty_str(obj.get("id")) {
                Some(id) => json!({ "kind": kind, "id": id }),
                None => json!({ "kind": "window" }),
            };
            NormalizedSlotRun {
                subject,
                session_id: explicit_sid.or(fallback_sid),
                is_draft_target: false,
                is_item_click: false,
            }
        }
        "project" => {
            let path = non_empty_str(obj.get("path"));
            let subject = match path {
                Some(p) => json!({ "kind": "project", "path": p }),
                None => json!({ "kind": "window" }),
            };
            NormalizedSlotRun {
                subject,
                session_id: explicit_sid.or(fallback_sid),
                is_draft_target: false,
                is_item_click: false,
            }
        }
        "page" => {
            let url = non_empty_str(obj.get("url"));
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let subject = match url {
                Some(u) => json!({ "kind": "page", "url": u, "title": title }),
                None => json!({ "kind": "window" }),
            };
            NormalizedSlotRun {
                subject,
                session_id: explicit_sid.or(fallback_sid),
                is_draft_target: false,
                is_item_click: false,
            }
        }
        _ => NormalizedSlotRun {
            subject: json!({ "kind": "window" }),
            session_id: explicit_sid.or(fallback_sid),
            is_draft_target: false,
            is_item_click: false,
        },
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SlotViewContext {
    pub(super) params: BTreeMap<String, String>,
    pub(super) about: Option<Value>,
    pub(super) project_path: Option<String>,
    pub(super) session_id: Option<String>,
}

fn extract_params_map(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();
    let Some(obj) = val.and_then(Value::as_object) else {
        return params;
    };
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            params.insert(k.clone(), s.to_owned());
        }
    }
    params
}

/// Builds `PluginViewAbout`, `params`, `projectPath`, and `sessionId` for `open_plugin_slot_view`
/// matching upstream `tool-slot.tsx`, `preview-slot.tsx`, `fence-slot.tsx`, and `card-slot.tsx`.
pub(super) fn build_slot_view_context(
    slot: &str,
    entry_id: &str,
    subject: &Value,
    active_session_id: Option<&str>,
    active_project_path: Option<&str>,
) -> SlotViewContext {
    let fallback_sid = active_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let fallback_proj = active_project_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let obj = subject.as_object();
    let mut params = extract_params_map(obj.and_then(|m| m.get("params")));
    let explicit_sid = obj.and_then(|m| {
        non_empty_str(m.get("sessionId")).or_else(|| non_empty_str(m.get("session_id")))
    });
    let explicit_proj = obj.and_then(|m| {
        non_empty_str(m.get("projectPath")).or_else(|| non_empty_str(m.get("project_path")))
    });
    let kind = obj
        .and_then(|m| m.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if slot == "thread.tool-card" || kind == "tool" {
        let sid = explicit_sid.or(fallback_sid);
        let call_id = obj.and_then(|m| {
            non_empty_str(m.get("callId"))
                .or_else(|| non_empty_str(m.get("call_id")))
                .or_else(|| non_empty_str(m.get("id")))
        });
        let about = match (&sid, &call_id) {
            (Some(s), Some(c)) => Some(json!({
                "kind": "tool",
                "entry": entry_id,
                "sessionId": s,
                "callId": c,
            })),
            _ => None,
        };
        return SlotViewContext {
            params,
            about,
            project_path: explicit_proj,
            session_id: sid,
        };
    }

    if slot == "file.preview" || kind == "file" {
        let project_path = explicit_proj.or(fallback_proj);
        let path = obj.and_then(|m| non_empty_str(m.get("path")));
        let sid = explicit_sid.or(fallback_sid);
        let about = match (&project_path, &path) {
            (Some(proj), Some(rel)) => {
                let mut map = Map::new();
                map.insert("kind".to_owned(), Value::String("file".to_owned()));
                map.insert("entry".to_owned(), Value::String(entry_id.to_owned()));
                map.insert("projectPath".to_owned(), Value::String(proj.clone()));
                map.insert("path".to_owned(), Value::String(rel.clone()));
                if let Some(s) = &sid {
                    map.insert("sessionId".to_owned(), Value::String(s.clone()));
                }
                Some(Value::Object(map))
            }
            _ => None,
        };
        return SlotViewContext {
            params,
            about,
            project_path,
            session_id: sid,
        };
    }

    if slot == "code.fence" || kind == "code" {
        let language = obj
            .and_then(|m| m.get("language"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let code_raw = obj
            .and_then(|m| m.get("code").or_else(|| m.get("text")))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let code: String = code_raw.chars().take(MAX_CODE_CHARS).collect();
        let sid = explicit_sid.or(fallback_sid);
        let about = Some(json!({
            "kind": "code",
            "entry": entry_id,
            "language": language,
            "code": code,
        }));
        return SlotViewContext {
            params,
            about,
            project_path: explicit_proj,
            session_id: sid,
        };
    }

    if slot == "overview.card" || slot == "usage.card" || kind == "card" {
        return SlotViewContext {
            params,
            about: Some(json!({
                "kind": "card",
                "entry": entry_id,
            })),
            project_path: explicit_proj,
            session_id: explicit_sid,
        };
    }

    // For other view slots (e.g., sidebar.page), accept flat string params when no `kind` is set.
    if kind.is_empty()
        && params.is_empty()
        && let Some(map) = obj
    {
        for (k, v) in map {
            if matches!(
                k.as_str(),
                "params" | "sessionId" | "session_id" | "projectPath" | "project_path"
            ) {
                continue;
            }
            if let Some(s) = v.as_str() {
                params.insert(k.clone(), s.to_owned());
            }
        }
    }

    SlotViewContext {
        params,
        about: None,
        project_path: explicit_proj,
        session_id: explicit_sid,
    }
}

impl Workbench {
    pub(super) fn active_live_session_id(&self) -> Option<String> {
        let session = self.sessions.get(self.active)?;
        if !session.session_available() {
            return None;
        }
        session.live.session_key().map(str::to_owned)
    }

    fn slot_items_key_for_entry(&self, entry: &Entry) -> SlotItemsKey {
        let session_id = if is_session_scoped_item_slot(&entry.slot) {
            self.active_live_session_id()
        } else {
            None
        };
        SlotItemsKey {
            plugin_id: entry.plugin_id.clone(),
            entry_id: entry.id.clone(),
            session_id,
        }
    }

    /// Opens a slot-backed plugin view with structured context (`thread.tool-card`,
    /// `file.preview`, `code.fence`, `overview.card`, `usage.card`, `sidebar.page`, etc.).
    /// Automatically switches to the Marketplace view host when invoked from another page.
    pub(crate) fn open_plugin_slot_view(
        &mut self,
        entry: Entry,
        subject: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view_id) = entry.view else {
            self.open_market_views(entry.plugin_id, window, cx);
            return;
        };
        let active_sid = self.active_live_session_id();
        let active_proj = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned);
        let ctx = build_slot_view_context(
            &entry.slot,
            &entry.id,
            &subject,
            active_sid.as_deref(),
            active_proj.as_deref(),
        );
        let view_entry = ViewEntry {
            plugin_id: entry.plugin_id,
            view_id,
            params: ctx.params,
            about: ctx.about,
            project_path: ctx.project_path,
            session_id: ctx.session_id,
        };
        if entry.slot == "sidebar.page" {
            self.open_plugin_standalone_page_entry(view_entry, Some(entry.key), window, cx);
        } else {
            self.open_market_view_entry(view_entry, window, cx);
        }
    }

    /// Runs a plugin content-slot action (`views.slotRun`) with real `sessionId` resolution,
    /// `draft`/`session`/`item` subject handling, anti-drift draft insert/replace, toast,
    /// view navigation, and refresh.
    pub(crate) fn run_market_plugin_slot(
        &mut self,
        plugin_id: String,
        entry_id: String,
        label: String,
        subject: Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            self.notice(
                action_error_text("request_failed", &label, None, self.theme),
                cx,
            );
            return;
        }
        let id = self.active;
        let active_sid = self.active_live_session_id();
        let current_draft = self.composer.value(cx);
        let current_selection = self.composer.selected_range(cx);
        let normalized =
            normalize_slot_run_subject(subject, active_sid.as_deref(), Some(&current_draft));
        let draft_anchor = normalized.is_draft_target.then(|| DraftAnchor {
            session_ix: id,
            session_key: active_sid.clone(),
            baseline_draft: current_draft,
            selection: current_selection,
        });

        let mut payload = json!({
            "action": "views.slotRun",
            "pluginId": plugin_id,
            "entryId": entry_id,
            "subject": normalized.subject,
        });
        if let Some(sid) = normalized.session_id.as_ref() {
            payload["sessionId"] = Value::String(sid.clone());
        }

        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.slot_run_pending.insert(
                (id, token),
                PendingSlotRun {
                    plugin_id,
                    entry_id,
                    label,
                    session_id: normalized.session_id,
                    draft_anchor,
                    is_item_click: normalized.is_item_click,
                },
            );
            cx.notify();
        } else {
            self.notice(
                action_error_text("request_failed", &label, None, self.theme),
                cx,
            );
        }
    }

    /// Returns cached `PluginSlotItem` JSON entries for a slot entry without triggering network
    /// I/O or per-frame serialization. Call `ensure_plugin_slot_items` /
    /// `refresh_plugin_slot_items_for_slot` on mount, session switch, or user refresh to load.
    pub(crate) fn plugin_slot_items(&self, entry: &Entry) -> Vec<Value> {
        if is_session_scoped_item_slot(&entry.slot) {
            let sid = self.active_live_session_id();
            if let Some(cached) = self.live_market.views.slot_items.get(&SlotItemsKey {
                plugin_id: entry.plugin_id.clone(),
                entry_id: entry.id.clone(),
                session_id: sid,
            }) {
                return cached.raw_items.clone();
            }
        }
        self.live_market
            .views
            .slot_items
            .get(&SlotItemsKey {
                plugin_id: entry.plugin_id.clone(),
                entry_id: entry.id.clone(),
                session_id: None,
            })
            .map(|c| c.raw_items.clone())
            .unwrap_or_default()
    }

    /// Idempotent, non-blocking trigger for loading or refreshing one item-slot entry when
    /// missing, invalidated, or past its `refreshAfter` deadline.
    pub(crate) fn ensure_plugin_slot_items(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        if !is_item_slot(&entry.slot) || self.live.is_none() || !self.services_ready() {
            return;
        }
        if self
            .live_market
            .views
            .surface_for(&entry.plugin_id)
            .is_some_and(|s| !s.missing_settings.is_empty())
        {
            return;
        }
        let key = self.slot_items_key_for_entry(entry);
        if self
            .live_market
            .views
            .slot_items_pending
            .values()
            .any(|p| p.key == key)
        {
            return;
        }
        let now = now_unix_ms();
        match self.live_market.views.slot_items.get(&key) {
            None => self.request_slot_items_for_key(key, false, cx),
            Some(cached)
                if cached.invalidated || cached.refresh_after_ms.is_some_and(|due| now >= due) =>
            {
                self.request_slot_items_for_key(key, true, cx);
            }
            Some(_) => {}
        }
    }

    /// Explicitly fetches or refreshes one item-slot entry (parallel-safe across entries/sessions).
    pub(crate) fn refresh_plugin_slot_items(
        &mut self,
        entry: &Entry,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_item_slot(&entry.slot) {
            return;
        }
        let key = self.slot_items_key_for_entry(entry);
        self.request_slot_items_for_key(key, fresh, cx);
    }

    /// Batch trigger for all enabled/visible entries of an item slot (e.g. `"board.status"` or
    /// `"statusbar.item"` on session switch or panel mount).
    pub(crate) fn refresh_plugin_slot_items_for_slot(
        &mut self,
        slot: &str,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_item_slot(slot) {
            return;
        }
        let entries: Vec<Entry> = self.plugin_slots(slot).cloned().collect();
        for entry in &entries {
            if fresh {
                self.refresh_plugin_slot_items(entry, true, cx);
            } else {
                self.ensure_plugin_slot_items(entry, cx);
            }
        }
    }

    /// Idempotently synchronizes all four official item slots (`statusbar.item`, `board.status`,
    /// `tray.widget`, `island.item`) for the active session and window. Safe to call on session
    /// switch, `slots.list` updates, and plugin hot-reload without blocking or redundant fetches.
    pub(crate) fn sync_plugin_slot_items_for_active_session(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        for slot in ALL_ITEM_SLOTS {
            self.refresh_plugin_slot_items_for_slot(slot, false, cx);
        }
    }

    pub(super) fn prune_slot_items_for_surfaces(&mut self, surfaces: &[WirePluginSurface]) {
        self.live_market
            .views
            .prune_slot_items_for_surfaces_state(surfaces);
    }

    /// Fetches slot items by `(plugin_id, entry_id)` using the current session context when
    /// applicable (used by the marketplace plugin-views directory and direct callers).
    pub(crate) fn fetch_market_plugin_slot_items(
        &mut self,
        plugin_id: String,
        entry_id: String,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        let session_scoped = self
            .live_market
            .views
            .surface_for(&plugin_id)
            .and_then(|s| s.slots.iter().find(|sl| sl.id == entry_id))
            .is_none_or(|sl| is_session_scoped_item_slot(&sl.slot));
        let key = SlotItemsKey {
            plugin_id,
            entry_id,
            session_id: if session_scoped {
                self.active_live_session_id()
            } else {
                None
            },
        };
        self.request_slot_items_for_key(key, fresh, cx);
    }

    pub(super) fn request_slot_items_for_key(
        &mut self,
        key: SlotItemsKey,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_market.views.slot_items_seq =
            self.live_market.views.slot_items_seq.saturating_add(1);
        let seq = self.live_market.views.slot_items_seq;
        self.live_market
            .views
            .slot_items_reads
            .insert(key.clone(), seq);

        let payload = json!({
            "action": "views.slotItems",
            "pluginId": key.plugin_id,
            "entryId": key.entry_id,
            "fresh": fresh,
            "sessionId": key.session_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .views
                .slot_items_pending
                .insert((id, token), PendingSlotItems { key, seq });
            cx.notify();
        }
    }

    pub(super) fn receive_slot_run_response(
        &mut self,
        pending: PendingSlotRun,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parsed = result
            .as_ref()
            .ok()
            .and_then(|v| serde_json::from_value::<WireViewsActionResponse>(v.clone()).ok())
            .filter(|r| r.action == "views.slotRun");

        match parsed {
            Some(resp) if resp.ok => {
                let will_open_view = resp.open.is_some();
                if (resp.insert.is_some() || resp.replace.is_some())
                    && let Some(anchor) = pending.draft_anchor
                {
                    self.apply_slot_draft_result(
                        anchor,
                        resp.insert.as_deref(),
                        resp.replace.as_deref(),
                        will_open_view,
                        window,
                        cx,
                    );
                }
                if let Some(msg) = resp.notice {
                    self.notice(msg, cx);
                }
                if let Some(open) = resp.open {
                    self.open_market_view(pending.plugin_id, open.view, open.params, window, cx);
                    return;
                }
                if pending.is_item_click {
                    self.request_slot_items_for_key(
                        SlotItemsKey {
                            plugin_id: pending.plugin_id.clone(),
                            entry_id: pending.entry_id,
                            session_id: pending.session_id,
                        },
                        true,
                        cx,
                    );
                }
                if self
                    .live_market
                    .views
                    .current_entry()
                    .is_some_and(|e| e.plugin_id == pending.plugin_id)
                    && !matches!(
                        self.live_market.views.view_state,
                        Some(LoadedViewState::Ready { ref view, .. }) if view.is_custom()
                    )
                {
                    self.request_quiet_active_view_refresh(cx);
                }
            }
            Some(resp) => {
                let err = resp.error.unwrap_or(PluginViewError {
                    code: "failed".to_owned(),
                    detail: None,
                });
                // Upstream `openLead`: a line that only informs opens its plugin instead of erroring.
                if pending.is_item_click && err.code == "not_found" {
                    self.open_market_views(pending.plugin_id, window, cx);
                    return;
                }
                self.notice(
                    action_error_text(&err.code, &pending.label, err.detail.as_deref(), self.theme),
                    cx,
                );
            }
            None => {
                self.notice(
                    action_error_text(
                        "request_failed",
                        &pending.label,
                        result.as_ref().err().map(String::as_str),
                        self.theme,
                    ),
                    cx,
                );
            }
        }
        cx.notify();
    }

    fn apply_slot_draft_result(
        &mut self,
        anchor: DraftAnchor,
        insert: Option<&str>,
        replace: Option<&str>,
        will_open_view: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_active =
            self.active == anchor.session_ix && self.active_live_session_id() == anchor.session_key;
        if !same_active {
            // Never overwrite a different session's composer or mutate a hidden session silently.
            self.notice(
                self.theme.tr(
                    "Session changed before plugin finished; draft was not overwritten.",
                    "已切换会话，未覆盖草稿。",
                ),
                cx,
            );
            return;
        }

        let current = self.composer.value(cx);
        let composing = self.composer.is_composing(cx);
        match apply_slot_draft_edit(
            &anchor.baseline_draft,
            &current,
            anchor.selection,
            composing,
            insert,
            replace,
        ) {
            DraftEditOutcome::Noop => {}
            DraftEditOutcome::Apply { text, caret } => {
                if let Some(sess) = self.sessions.get_mut(self.active) {
                    sess.draft = text.clone();
                }
                self.composer
                    .set_value_with_selection(text, caret..caret, window, cx);
                if self.page == Page::Chat && !will_open_view {
                    self.composer.focus(window, cx);
                }
            }
            DraftEditOutcome::Composing => {
                self.notice(
                    self.theme.tr(
                        "Finished while typing with IME; draft was not overwritten.",
                        "输入法组合期间未覆盖草稿。",
                    ),
                    cx,
                );
            }
            DraftEditOutcome::Drifted => {
                self.notice(
                    self.theme.tr(
                        "Draft changed before plugin finished; your edits were kept.",
                        "草稿在插件返回前已变更，已保留你的输入。",
                    ),
                    cx,
                );
            }
        }
    }

    pub(super) fn receive_slot_items_response(
        &mut self,
        pending: PendingSlotItems,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.views.slot_items_reads.get(&pending.key) != Some(&pending.seq) {
            return;
        }
        let raw_items = result
            .as_ref()
            .ok()
            .and_then(|v| v.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let parsed = result
            .as_ref()
            .ok()
            .and_then(|v| serde_json::from_value::<WireSlotItemsResponse>(v.clone()).ok())
            .filter(|r| r.action == "views.slotItems");

        match parsed {
            Some(resp) if resp.ok => {
                let refresh_secs = resp
                    .refresh_seconds
                    .map(|s| s.clamp(MIN_ITEM_REFRESH_SECS, MAX_ITEM_REFRESH_SECS));
                let refresh_after_ms =
                    refresh_secs.map(|s| now_unix_ms().saturating_add(s.saturating_mul(1000)));
                self.live_market.views.slot_items.insert(
                    pending.key.clone(),
                    SlotItemsCacheEntry {
                        items: resp.items,
                        raw_items,
                        refresh_after_ms,
                        invalidated: false,
                    },
                );
                self.schedule_slot_items_timer(pending.key, pending.seq, refresh_secs, cx);
            }
            Some(_) | None => {
                let entry = self
                    .live_market
                    .views
                    .slot_items
                    .entry(pending.key.clone())
                    .or_default();
                entry.invalidated = false;
                entry.refresh_after_ms = Some(now_unix_ms().saturating_add(FAILED_ITEM_RETRY_MS));
                self.live_market
                    .views
                    .slot_items_timers
                    .remove(&pending.key);
            }
        }
        cx.notify();
    }

    pub(super) fn handle_slot_items_push_event(
        &mut self,
        key: SlotItemsKey,
        shows: Option<WireSlotItemsPayload>,
        raw_items: Option<Vec<Value>>,
        again: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(payload) = shows {
            self.live_market.views.slot_items_seq =
                self.live_market.views.slot_items_seq.saturating_add(1);
            let seq = self.live_market.views.slot_items_seq;
            self.live_market
                .views
                .slot_items_reads
                .insert(key.clone(), seq);
            let refresh_secs = payload
                .refresh_seconds
                .map(|s| s.clamp(MIN_ITEM_REFRESH_SECS, MAX_ITEM_REFRESH_SECS));
            let refresh_after_ms =
                refresh_secs.map(|s| now_unix_ms().saturating_add(s.saturating_mul(1000)));
            let plugin_id = key.plugin_id.clone();
            let entry_id = key.entry_id.clone();
            let is_window_wide = key.session_id.is_none();
            self.live_market.views.slot_items.insert(
                key.clone(),
                SlotItemsCacheEntry {
                    items: payload.items,
                    raw_items: raw_items.unwrap_or_default(),
                    refresh_after_ms,
                    invalidated: false,
                },
            );
            self.schedule_slot_items_timer(key, seq, refresh_secs, cx);

            // Window-wide push (`session_id == None`): invalidate session-specific caches for the
            // same `(plugin_id, entry_id)` and refresh the active session if cached.
            if is_window_wide {
                let mut to_refresh = Vec::new();
                let active_sid = self.active_live_session_id();
                for (other_key, cached) in self.live_market.views.slot_items.iter_mut() {
                    if other_key.plugin_id == plugin_id
                        && other_key.entry_id == entry_id
                        && other_key.session_id.is_some()
                    {
                        cached.invalidated = true;
                        if other_key.session_id == active_sid {
                            to_refresh.push(other_key.clone());
                        }
                    }
                }
                for refresh_key in to_refresh {
                    self.request_slot_items_for_key(refresh_key, false, cx);
                }
            }
        } else {
            // Script stopped or cleared its output: keep last items visible until asked again.
            if let Some(cached) = self.live_market.views.slot_items.get_mut(&key) {
                cached.invalidated = true;
                cached.refresh_after_ms = None;
            }
            self.live_market.views.slot_items_timers.remove(&key);
            if again {
                self.request_slot_items_for_key(key, false, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn invalidate_slot_items_for_plugin(
        &mut self,
        plugin_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let active_sid = self.active_live_session_id();
        let mut to_refresh = Vec::new();
        for (key, cached) in self.live_market.views.slot_items.iter_mut() {
            if plugin_id.is_none_or(|pid| key.plugin_id == pid) {
                cached.invalidated = true;
                cached.refresh_after_ms = None;
                if key.session_id.is_none() || key.session_id == active_sid {
                    to_refresh.push(key.clone());
                }
            }
        }
        for key in &to_refresh {
            self.live_market.views.slot_items_timers.remove(key);
        }
        for key in to_refresh {
            self.request_slot_items_for_key(key, false, cx);
        }
    }

    fn schedule_slot_items_timer(
        &mut self,
        key: SlotItemsKey,
        seq: u64,
        seconds: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.live_market.views.slot_items_timers.remove(&key);
        let Some(secs) = seconds else {
            return;
        };
        let key_for_task = key.clone();
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(secs))
                .await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    if this.live_market.views.slot_items_reads.get(&key_for_task) != Some(&seq) {
                        return;
                    }
                    if let Some(cached) = this.live_market.views.slot_items.get_mut(&key_for_task) {
                        cached.invalidated = true;
                    }
                    // Only auto-refresh if still relevant to the active session or window-wide.
                    let relevant = key_for_task.session_id.is_none()
                        || key_for_task.session_id == this.active_live_session_id();
                    if relevant {
                        this.request_slot_items_for_key(key_for_task, true, cx);
                    }
                });
            }
        });
        self.live_market.views.slot_items_timers.insert(key, task);
    }

    pub(super) fn directory_slot_items(
        &self,
        plugin_id: &str,
        entry_id: &str,
        slot: &str,
    ) -> Option<&[WireSlotItem]> {
        if is_session_scoped_item_slot(slot) {
            let sid = self.active_live_session_id();
            if let Some(cached) = self.live_market.views.slot_items.get(&SlotItemsKey {
                plugin_id: plugin_id.to_owned(),
                entry_id: entry_id.to_owned(),
                session_id: sid,
            }) {
                return Some(&cached.items);
            }
        }
        self.live_market
            .views
            .slot_items
            .get(&SlotItemsKey {
                plugin_id: plugin_id.to_owned(),
                entry_id: entry_id.to_owned(),
                session_id: None,
            })
            .map(|c| c.items.as_slice())
    }
}
