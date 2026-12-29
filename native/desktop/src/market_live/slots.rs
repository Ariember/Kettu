//! Workbench plugin entries are shared across the sessions of one host window.
use crate::{
    Page, Workbench,
    market_live::views::model::PluginViewOpen,
    settings::controls::{card, ghost_btn, setting_row, switch_btn},
    ui::{col, row},
};
use gpui::{AnyElement, Context, Div, SharedString, Window, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_SLOT_ITEM_ID_CHARS: usize = 100;

/// Sanitized click target fields extracted from a `PluginSlotItem` payload.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SlotItemLead {
    pub(crate) id: Option<String>,
    pub(crate) open: Option<PluginViewOpen>,
    pub(crate) url: Option<String>,
}

/// Target passed to `Workbench::invoke_plugin_slot_item` by item-slot hosts
/// (`board.status`, `statusbar.item`, `island.item`, `tray.widget`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SlotItemTarget {
    Item(SlotItemLead),
    Error,
    Empty,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SlotItemDispatch {
    OpenMissingSetting {
        plugin_id: String,
        setting_key: String,
    },
    OpenPluginHome {
        plugin_id: String,
    },
    OpenView {
        plugin_id: String,
        view_id: String,
        params: BTreeMap<String, String>,
    },
    OpenUrl {
        url: String,
    },
    OpenEntryView {
        subject: Value,
    },
    RunItem {
        subject: Value,
    },
}

fn sanitize_slot_item_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().count() > MAX_SLOT_ITEM_ID_CHARS
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn sanitize_slot_item_open(raw: &Value) -> Option<PluginViewOpen> {
    let parsed: PluginViewOpen = serde_json::from_value(raw.clone()).ok()?;
    let view = parsed.view.trim();
    if view.is_empty() || view.chars().any(char::is_control) {
        return None;
    }
    let params = parsed
        .params
        .into_iter()
        .filter_map(|(k, v)| {
            let key = k.trim();
            if key.is_empty()
                || key.chars().any(char::is_control)
                || v.chars().any(char::is_control)
            {
                return None;
            }
            Some((key.to_owned(), v))
        })
        .collect();
    Some(PluginViewOpen {
        view: view.to_owned(),
        params,
    })
}

fn sanitize_slot_item_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

impl SlotItemLead {
    /// Extracts sanitized `id`, `open`, and `url` fields from a raw `PluginSlotItem` JSON value.
    pub(crate) fn from_raw_value(raw: &Value) -> Self {
        let Some(obj) = raw.as_object() else {
            return Self::default();
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .and_then(sanitize_slot_item_id);
        let open = obj.get("open").and_then(sanitize_slot_item_open);
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .and_then(sanitize_slot_item_url);
        Self { id, open, url }
    }

    /// Builds `{ "kind": "item", "id"?: ... }` matching `src/shared/plugin-slot-content.ts`.
    pub(crate) fn subject(&self) -> Value {
        match self.id.as_deref() {
            Some(id) => json!({ "kind": "item", "id": id }),
            None => json!({ "kind": "item" }),
        }
    }
}

fn resolve_slot_item_dispatch(
    entry: &Entry,
    target: &SlotItemTarget,
    missing_setting: Option<String>,
) -> SlotItemDispatch {
    if let Some(setting_key) = missing_setting {
        return SlotItemDispatch::OpenMissingSetting {
            plugin_id: entry.plugin_id.clone(),
            setting_key,
        };
    }
    if matches!(target, SlotItemTarget::Error) {
        return SlotItemDispatch::OpenPluginHome {
            plugin_id: entry.plugin_id.clone(),
        };
    }
    if let SlotItemTarget::Item(lead) = target {
        if let Some(open) = &lead.open {
            return SlotItemDispatch::OpenView {
                plugin_id: entry.plugin_id.clone(),
                view_id: open.view.clone(),
                params: open.params.clone(),
            };
        }
        if let Some(url) = &lead.url {
            return SlotItemDispatch::OpenUrl { url: url.clone() };
        }
    }
    let subject = match target {
        SlotItemTarget::Item(lead) => lead.subject(),
        SlotItemTarget::Empty | SlotItemTarget::Error => Value::Null,
    };
    if entry.view.is_some() {
        SlotItemDispatch::OpenEntryView { subject }
    } else {
        SlotItemDispatch::RunItem { subject }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    pub(crate) plugin_id: String,
    pub(crate) plugin_name: String,
    pub(crate) slot: String,
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) description: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) view: Option<String>,
    #[serde(default)]
    pub(crate) when: BTreeMap<String, Vec<String>>,
    pub(crate) shown: bool,
    pub(crate) offered: bool,
    pub(crate) placement: Option<String>,
    pub(crate) position: Option<usize>,
}

#[derive(Deserialize)]
struct Response {
    entries: Vec<Entry>,
}

#[derive(Default)]
pub(crate) struct State {
    entries: Vec<Entry>,
    loaded: bool,
    pending: Option<(usize, u32)>,
    dirty: bool,
    failed: bool,
    last_session: Option<usize>,
}

impl State {
    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.failed
    }

    fn visible<'a>(&'a self, slot: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries
            .iter()
            .filter(move |e| e.slot == slot && e.shown)
    }
    fn accepted(&self, entry: &Entry) -> bool {
        self.entries
            .iter()
            .any(|e| e.key == entry.key && e.slot == entry.slot && e.shown && e.view == entry.view)
    }
}

impl Workbench {
    pub(crate) fn plugin_notice_entries(&self) -> impl Iterator<Item = &Entry> {
        self.live_market
            .slots
            .entries
            .iter()
            .filter(|e| e.slot == "notice.kind")
    }

    pub(crate) fn plugin_notice_pending(&self) -> bool {
        self.live_market.slots.pending.is_some()
    }

    pub(crate) fn show_plugin_notice_kind(
        &mut self,
        key: &str,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if self.services_ready()
            && !self.is_remote_workspace()
            && self.live_settings.plugin_notice_support
            && self
                .plugin_notice_entries()
                .any(|e| e.key == key && e.shown != shown)
        {
            self.request_slots(json!({"action":"slots.show","key":key,"shown":shown}), cx);
            cx.notify();
        }
    }

    pub(crate) fn plugin_slots<'a>(&'a self, slot: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.live_market.slots.visible(slot)
    }

    fn first_missing_setting_for_plugin(&self, plugin_id: &str) -> Option<String> {
        let surface = self.live_market.views.surface_for(plugin_id)?;
        if surface.missing_settings.is_empty() {
            return None;
        }
        Some(
            surface
                .missing_settings
                .iter()
                .map(|m| m.key.trim())
                .find(|k| !k.is_empty())
                .unwrap_or_default()
                .to_owned(),
        )
    }

    pub(crate) fn invoke_plugin_slot(
        &mut self,
        entry: Entry,
        subject: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_market.slots.accepted(&entry) || !self.services_ready() {
            self.notice(
                self.theme
                    .tr("This plugin entry is unavailable.", "此插件入口已不可用。"),
                cx,
            );
            return;
        }
        if let Some(setting_key) = self.first_missing_setting_for_plugin(&entry.plugin_id) {
            self.open_market_plugin_setting(entry.plugin_id, setting_key, window, cx);
            return;
        }
        if entry.view.is_some() {
            if entry.slot == "sidebar.page" {
                self.set_active_plugin_sidebar_page(Some(entry.key.clone()));
            }
            self.open_plugin_slot_view(entry, subject, window, cx);
        } else {
            self.run_market_plugin_slot(
                entry.plugin_id,
                entry.id,
                entry.title,
                subject,
                window,
                cx,
            );
        }
    }

    /// Unified click dispatcher for item slots (`board.status`, `statusbar.item`, `island.item`,
    /// `tray.widget`), matching upstream `slot-items.ts::openLead`:
    /// `missing_settings` -> error home -> `item.open` -> `item.url` -> `entry.view` -> `slotRun`.
    pub(crate) fn invoke_plugin_slot_item(
        &mut self,
        entry: Entry,
        target: SlotItemTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_market.slots.accepted(&entry) || !self.services_ready() {
            self.notice(
                self.theme
                    .tr("This plugin entry is unavailable.", "此插件入口已不可用。"),
                cx,
            );
            return;
        }
        let missing = self.first_missing_setting_for_plugin(&entry.plugin_id);
        match resolve_slot_item_dispatch(&entry, &target, missing) {
            SlotItemDispatch::OpenMissingSetting {
                plugin_id,
                setting_key,
            } => {
                self.open_market_plugin_setting(plugin_id, setting_key, window, cx);
            }
            SlotItemDispatch::OpenPluginHome { plugin_id } => {
                self.navigate(Page::Marketplace, window, cx);
                self.open_market_views(plugin_id, window, cx);
            }
            SlotItemDispatch::OpenView {
                plugin_id,
                view_id,
                params,
            } => {
                self.navigate(Page::Marketplace, window, cx);
                self.open_market_view(plugin_id, view_id, params, window, cx);
            }
            SlotItemDispatch::OpenUrl { url } => {
                self.request_link(&url, window, cx);
            }
            SlotItemDispatch::OpenEntryView { subject } => {
                if entry.slot == "sidebar.page" {
                    self.set_active_plugin_sidebar_page(Some(entry.key.clone()));
                }
                self.open_plugin_slot_view(entry, subject, window, cx);
            }
            SlotItemDispatch::RunItem { subject } => {
                self.run_market_plugin_slot(
                    entry.plugin_id,
                    entry.id,
                    entry.title,
                    subject,
                    window,
                    cx,
                );
            }
        }
    }

    fn request_slots(&mut self, payload: Value, cx: &mut Context<Self>) {
        if self.live_market.slots.pending.is_some() {
            return;
        }
        let id = self.active;
        let token = self.send_service("market", id, payload, cx);
        let state = &mut self.live_market.slots;
        state.pending = token.map(|token| (id, token));
        state.dirty = false;
        state.failed = token.is_none();
        if token.is_none() {
            self.notice(
                self.theme
                    .tr("Could not load plugin entries.", "无法加载插件入口。"),
                cx,
            );
        }
    }
    pub(crate) fn ensure_workbench_slots(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.active >= self.sessions.len() {
            return;
        }
        let state = &self.live_market.slots;
        if state.pending.is_some() || state.failed {
            return;
        }
        if !state.loaded || state.dirty {
            self.request_slots(json!({"action":"slots.list","refresh":state.dirty}), cx);
        } else if state.last_session != Some(self.active) {
            self.refresh_slot_items(cx);
        }
    }
    fn refresh_slot_items(&mut self, cx: &mut Context<Self>) {
        self.live_market.slots.last_session = Some(self.active);
        self.on_market_views_session_changed(cx);
    }
    pub(super) fn receive_workbench_slots(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_market.slots;
        if token == 0 && result.as_ref().is_ok_and(|v| v["event"] == "slotsChanged") {
            state.dirty = true;
            state.failed = false;
            cx.notify();
            return true;
        }
        if state.pending != Some((id, token)) {
            return false;
        }
        state.pending = None;
        match result
            .as_ref()
            .ok()
            .and_then(|value| serde_json::from_value::<Response>(value.clone()).ok())
        {
            Some(response) => {
                state.entries = response.entries;
                state.loaded = true;
                state.failed = false;
                self.refresh_slot_items(cx);
            }
            None => {
                state.failed = true;
                self.notice(
                    self.theme.tr(
                        "Could not load or change plugin entries.",
                        "无法加载或更改插件入口。",
                    ),
                    cx,
                );
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn plugin_slot_preferences(
        &self,
        slot: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let state = &self.live_market.slots;
        let mut rows = state.entries.iter().filter(|e| e.slot == slot).peekable();
        rows.peek()?;
        let (id, title) = if slot == "sidebar.page" {
            (
                "appearance-sidebar-plugin-pages",
                t.setting("appearance.sidebarPages.plugins"),
            )
        } else {
            (
                "appearance-toolbar-plugin-buttons",
                t.setting("appearance.toolbar.plugins"),
            )
        };
        let mut section = card(t, false);
        let mut controls = col().gap(px(8.)).min_w(px(0.));
        for entry in rows {
            controls = controls.child(self.render_plugin_entry_switch(entry, false, cx));
        }
        section = section.child(setting_row(
            t,
            id,
            self.settings.row_state(),
            true,
            title,
            None,
            controls,
        ));
        Some(section)
    }

    fn render_plugin_entry_switch(
        &self,
        entry: &Entry,
        detailed: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = entry.key.clone();
        let shown = entry.shown;
        let label = if detailed {
            format!("{} · {}", entry.plugin_name, entry.title)
        } else {
            entry.title.clone()
        };
        let mut text = col().flex_1().min_w(px(0.)).gap(px(3.)).child(
            div()
                .truncate()
                .text_color(t.c("shell-row"))
                .text_size(px(t.ui))
                .child(label),
        );
        if detailed {
            let suffix = entry
                .description
                .as_ref()
                .map(|s| format!(" · {s}"))
                .unwrap_or_default();
            let kind = if entry.offered {
                t.tr("Optional", "可选")
            } else {
                t.tr("Default", "默认")
            };
            text = text.child(
                div()
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(format!("{} · {kind}{suffix}", entry.slot)),
            );
        }
        row()
            .gap(px(12.))
            .min_w(px(0.))
            .justify_between()
            .child(text)
            .child(switch_btn(
                t,
                SharedString::from(format!("plugin-slot-{}", entry.key)),
                shown,
                self.live_market.slots.pending.is_some(),
                cx,
                move |this, _, cx| {
                    this.request_slots(json!({"action":"slots.show","key":key,"shown":!shown}), cx);
                    cx.notify();
                },
            ))
    }

    pub(crate) fn render_plugin_entries(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let state = &self.live_market.slots;
        let mut body = col()
            .id("market-plugin-slots")
            .overflow_y_scroll()
            .min_h(px(0.))
            .w_full()
            .flex_1()
            .gap(px(8.))
            .child(
                row()
                    .justify_between()
                    .child(t.tr("Plugin entries", "插件入口"))
                    .child(ghost_btn(
                        t,
                        "reload-entries",
                        t.tr("Refresh", "刷新"),
                        cx,
                        |this, _, cx| {
                            this.request_slots(json!({"action":"slots.list","refresh":true}), cx);
                            cx.notify();
                        },
                    )),
            );
        if state.failed || state.entries.is_empty() {
            body = body.child(div().py(px(18.)).text_color(t.c("shell-muted")).child(
                if state.failed {
                    t.tr(
                        "Could not load plugin entries. Try refreshing.",
                        "无法加载插件入口，请刷新重试。",
                    )
                } else if state.loaded {
                    t.tr(
                        "No enabled plugins have workbench entries.",
                        "尚无已启用的插件提供工作台入口。",
                    )
                } else {
                    t.tr("Loading plugin entries…", "正在加载插件入口…")
                },
            ));
        }
        if !state.entries.is_empty() {
            let count = state.entries.len();
            body = body.child(
                gpui::uniform_list(
                    "plugin-entries-list",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|i| this.live_market.slots.entries.get(i))
                            .map(|entry| {
                                div()
                                    .h(px(62.))
                                    .py(px(8.))
                                    .px(px(12.))
                                    .child(this.render_plugin_entry_switch(entry, true, cx))
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .min_h(px(0.)),
            );
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_or_replaced_entries_do_not_dispatch_from_stale_menus() {
        let mut entry = Entry {
            slot: "sidebar.page".into(),
            key: "p0123456789ab/metrics".into(),
            view: Some("metrics".into()),
            shown: true,
            ..Default::default()
        };
        let mut state = State {
            entries: vec![entry.clone()],
            ..Default::default()
        };
        assert!(state.accepted(&entry));
        assert_eq!(state.visible("sidebar.page").count(), 1);
        state.entries[0].shown = false;
        assert_eq!(state.visible("sidebar.page").count(), 0);
        assert!(!state.accepted(&entry));
        state.entries[0].shown = true;
        entry.view = Some("replaced".into());
        assert!(!state.accepted(&entry));
    }

    #[test]
    fn slot_item_lead_parses_open_url_and_id_safely() {
        let lead = SlotItemLead::from_raw_value(&json!({
            "id": "  job-42  ",
            "text": "Deploy",
            "open": { "view": "pipeline", "params": { "run": "42", "  ": "drop" } },
            "url": "https://ci.example.com/runs/42"
        }));
        assert_eq!(lead.id.as_deref(), Some("job-42"));
        assert_eq!(lead.subject(), json!({ "kind": "item", "id": "job-42" }));
        let open = lead.open.expect("open view parsed");
        assert_eq!(open.view, "pipeline");
        assert_eq!(open.params.get("run").map(String::as_str), Some("42"));
        assert_eq!(open.params.len(), 1);
        assert_eq!(lead.url.as_deref(), Some("https://ci.example.com/runs/42"));

        // Reject unsafe URL schemes and control characters in id/open.
        let unsafe_lead = SlotItemLead::from_raw_value(&json!({
            "id": "bad\nid",
            "open": { "view": "   " },
            "url": "javascript:alert(1)"
        }));
        assert!(unsafe_lead.id.is_none());
        assert!(unsafe_lead.open.is_none());
        assert!(unsafe_lead.url.is_none());
        assert_eq!(unsafe_lead.subject(), json!({ "kind": "item" }));
    }

    #[test]
    fn slot_item_dispatch_matches_upstream_open_lead_priority() {
        let mut entry = Entry {
            plugin_id: "acme.ci".into(),
            slot: "board.status".into(),
            id: "ci".into(),
            key: "acme.ci:board.status:ci".into(),
            view: Some("overview".into()),
            shown: true,
            ..Default::default()
        };
        let lead_all = SlotItemLead::from_raw_value(&json!({
            "id": "job-42",
            "open": { "view": "run", "params": { "id": "42" } },
            "url": "https://ci.example.com/42"
        }));

        // 1. missing_settings takes precedence over everything.
        assert_eq!(
            resolve_slot_item_dispatch(
                &entry,
                &SlotItemTarget::Item(lead_all.clone()),
                Some("api_token".into()),
            ),
            SlotItemDispatch::OpenMissingSetting {
                plugin_id: "acme.ci".into(),
                setting_key: "api_token".into(),
            }
        );

        // 2. Error row opens plugin home.
        assert_eq!(
            resolve_slot_item_dispatch(&entry, &SlotItemTarget::Error, None),
            SlotItemDispatch::OpenPluginHome {
                plugin_id: "acme.ci".into(),
            }
        );

        // 3. item.open beats item.url, entry.view, and slotRun.
        let mut expected_params = BTreeMap::new();
        expected_params.insert("id".to_owned(), "42".to_owned());
        assert_eq!(
            resolve_slot_item_dispatch(&entry, &SlotItemTarget::Item(lead_all), None),
            SlotItemDispatch::OpenView {
                plugin_id: "acme.ci".into(),
                view_id: "run".into(),
                params: expected_params,
            }
        );

        // 4. item.url beats entry.view and slotRun.
        let lead_url = SlotItemLead::from_raw_value(&json!({
            "id": "job-42",
            "url": "https://ci.example.com/42"
        }));
        assert_eq!(
            resolve_slot_item_dispatch(&entry, &SlotItemTarget::Item(lead_url), None),
            SlotItemDispatch::OpenUrl {
                url: "https://ci.example.com/42".into(),
            }
        );

        // 5. entry.view beats slotRun and receives normalized item subject.
        let lead_plain = SlotItemLead::from_raw_value(&json!({ "id": "job-42" }));
        assert_eq!(
            resolve_slot_item_dispatch(&entry, &SlotItemTarget::Item(lead_plain.clone()), None),
            SlotItemDispatch::OpenEntryView {
                subject: json!({ "kind": "item", "id": "job-42" }),
            }
        );

        // 6. Without open/url/entry.view, invokes slotRun with `{ kind: "item", id }`.
        entry.view = None;
        assert_eq!(
            resolve_slot_item_dispatch(&entry, &SlotItemTarget::Item(lead_plain), None),
            SlotItemDispatch::RunItem {
                subject: json!({ "kind": "item", "id": "job-42" }),
            }
        );

        // 7. Empty tile without entry.view keeps Value::Null subject.
        assert_eq!(
            resolve_slot_item_dispatch(&entry, &SlotItemTarget::Empty, None),
            SlotItemDispatch::RunItem {
                subject: Value::Null,
            }
        );
    }
}
