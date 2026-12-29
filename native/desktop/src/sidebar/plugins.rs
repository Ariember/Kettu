//! Sidebar & Activity bar integration for plugin content slots (`sidebar.page` & `menu.item`).
//! Mirrors `src/shared/plugin-slots.ts`, `src/shared/plugin-slot-content.ts`,
//! `src/shared/sidebar-pages.ts`, and upstream `features/slots/{sidebar-slot,menu-slot,plugin-icon}`.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, MouseDownEvent, Role, SharedString,
    Stateful, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use serde_json::{Value, json};

use super::{HoveredItem, Metrics, ROW_RADIUS, SidebarPopup};
use crate::{
    Page, Workbench,
    actions::Overlay,
    market_live::slots::Entry,
    ui::{Theme, icon, row},
};

/// Upper bound of a numeric plugin badge (`PLUGIN_SLOT_LIMITS.badge`).
const MAX_PLUGIN_BADGE: usize = 999_999;

/// Maximum inline plugin `menu.item` rows before collapsing the rest under "More from plugins"
/// (`FITS = 3` in upstream `features/slots/menu-slot.tsx`).
pub(super) const INLINE_MENU_FITS: usize = 3;

/// Badge set by a plugin's script on one of its `sidebar.page` entries (`number | true`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginBadge {
    Dot,
    Count(usize),
}

impl PluginBadge {
    /// Parses a single badge entry from a `plugins.badges` payload (`true` or `1..=999_999`).
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(true) => Some(Self::Dot),
            Value::Number(num) => {
                let raw = num.as_u64().or_else(|| {
                    num.as_f64()
                        .filter(|f| f.is_finite() && *f >= 1.0)
                        .map(|f| f.floor() as u64)
                })?;
                if raw == 0 {
                    return None;
                }
                let capped = (raw as usize).min(MAX_PLUGIN_BADGE);
                Some(Self::Count(capped))
            }
            _ => None,
        }
    }

    pub(crate) fn classic_label(self) -> Option<String> {
        match self {
            Self::Dot => None,
            Self::Count(n) => Some(if n > 99 {
                "99+".to_owned()
            } else {
                n.to_string()
            }),
        }
    }

    pub(crate) fn activity_label(self) -> Option<String> {
        match self {
            Self::Dot => None,
            Self::Count(n) => Some(if n > 9 {
                "9+".to_owned()
            } else {
                n.to_string()
            }),
        }
    }

    pub(crate) fn detail_text(self, t: Theme) -> String {
        match self {
            Self::Dot => t.tr("New", "有新动态").to_owned(),
            Self::Count(n) => n.to_string(),
        }
    }
}

/// Per-sidebar state for plugin pages, badges, and menu disclosure.
#[derive(Default)]
pub(crate) struct State {
    /// Immediate local visibility overrides toggled from the sidebar/Activity bar before the
    /// next host settings snapshot refreshes `Entry::shown`.
    visibility_overrides: HashMap<String, bool>,
    /// Immediate local plugin page order override after an in-bar drag before host sync.
    pub(crate) page_order: Vec<String>,
    /// Live badges keyed by `plugin_id -> entry_id -> PluginBadge`.
    pub(crate) badges: HashMap<String, HashMap<String, PluginBadge>>,
    /// Currently open plugin `sidebar.page` key (for active highlight in Classic & Activity bar).
    pub(crate) active_page_key: Option<String>,
    /// Whether the project popup's overflow plugin menu (`> 3` items) is expanded.
    pub(super) project_menu_expanded: bool,
}

impl State {
    /// Applies a `plugins.badges` payload (either `{ badges: {...} }` or the inner map directly).
    /// Returns `true` when the badge map changed.
    pub(crate) fn apply_badges_json(&mut self, payload: &Value) -> bool {
        let root = payload
            .as_object()
            .and_then(|obj| obj.get("badges"))
            .unwrap_or(payload);
        let Some(by_plugin) = root.as_object() else {
            return false;
        };
        let mut next: HashMap<String, HashMap<String, PluginBadge>> = HashMap::new();
        for (plugin_id, entries_val) in by_plugin {
            let Some(entries_obj) = entries_val.as_object() else {
                continue;
            };
            let mut per_entry = HashMap::new();
            for (entry_id, badge_val) in entries_obj {
                if let Some(badge) = PluginBadge::from_json(badge_val) {
                    per_entry.insert(entry_id.clone(), badge);
                }
            }
            if !per_entry.is_empty() {
                next.insert(plugin_id.clone(), per_entry);
            }
        }
        if self.badges == next {
            return false;
        }
        self.badges = next;
        true
    }

    pub(crate) fn badge_for(&self, plugin_id: &str, entry_id: &str) -> Option<PluginBadge> {
        self.badges.get(plugin_id)?.get(entry_id).copied()
    }

    /// Resolves whether a plugin `sidebar.page` entry is hidden, using `entry.shown` as the
    /// authoritative source (with immediate local override while settings sync is in flight).
    pub(crate) fn is_entry_hidden(&self, entry: &Entry) -> bool {
        !self
            .visibility_overrides
            .get(&entry.key)
            .copied()
            .unwrap_or(entry.shown)
    }

    pub(crate) fn set_page_hidden(&mut self, key: &str, hidden: bool) {
        self.visibility_overrides.insert(key.to_owned(), !hidden);
    }

    pub(crate) fn toggle_entry_hidden(&mut self, entry: &Entry) -> bool {
        let next_hidden = !self.is_entry_hidden(entry);
        self.set_page_hidden(&entry.key, next_hidden);
        next_hidden
    }

    /// Orders currently available plugin `sidebar.page` entries primarily by `entry.position`
    /// (falling back to arrival order, or a local drag override in `page_order`), deduplicated
    /// by `entry.key`.
    pub(crate) fn ordered_pages<'a>(&self, entries: &[&'a Entry]) -> Vec<&'a Entry> {
        if entries.is_empty() {
            return Vec::new();
        }
        let mut seen: HashSet<&str> = HashSet::with_capacity(entries.len());
        let mut unique: Vec<(usize, &'a Entry)> = entries
            .iter()
            .copied()
            .filter(|entry| seen.insert(entry.key.as_str()))
            .enumerate()
            .collect();
        if self.page_order.is_empty() {
            unique.sort_by_key(|&(arrival, entry)| (entry.position.unwrap_or(usize::MAX), arrival));
            return unique.into_iter().map(|(_, entry)| entry).collect();
        }
        let by_key: HashMap<&str, &'a Entry> = unique
            .iter()
            .map(|&(_, entry)| (entry.key.as_str(), entry))
            .collect();
        let mut emitted: HashSet<&str> = HashSet::with_capacity(unique.len());
        let mut out = Vec::with_capacity(unique.len());
        for key in &self.page_order {
            if let Some(&entry) = by_key.get(key.as_str())
                && emitted.insert(entry.key.as_str())
            {
                out.push(entry);
            }
        }
        unique.sort_by_key(|&(arrival, entry)| (entry.position.unwrap_or(usize::MAX), arrival));
        for (_, entry) in unique {
            if emitted.insert(entry.key.as_str()) {
                out.push(entry);
            }
        }
        out
    }

    /// Reorders visible plugin pages while keeping hidden and uninstalled plugin page slots intact.
    pub(crate) fn reorder_visible_pages(
        &mut self,
        visible_keys: &[String],
        from_index: usize,
        to_index: usize,
    ) -> bool {
        if from_index == to_index
            || from_index >= visible_keys.len()
            || to_index >= visible_keys.len()
        {
            return false;
        }
        let moving = &visible_keys[from_index];
        let target = &visible_keys[to_index];
        if moving == target {
            return false;
        }
        for key in visible_keys {
            if !self.page_order.iter().any(|existing| existing == key) {
                self.page_order.push(key.clone());
            }
        }
        let Some(from_full) = self.page_order.iter().position(|k| k == moving) else {
            return false;
        };
        let moved = self.page_order.remove(from_full);
        let Some(to_full) = self.page_order.iter().position(|k| k == target) else {
            self.page_order.insert(from_full, moved);
            return false;
        };
        let insert_at = if from_index < to_index {
            to_full + 1
        } else {
            to_full
        };
        self.page_order.insert(insert_at, moved);
        true
    }
}

/// Unified sidebar page slot item interleaving built-in pages with plugin `sidebar.page` entries
/// according to each plugin entry's `position`.
#[derive(Clone, Copy, Debug)]
pub(super) enum MergedSidebarPage<'a, TBuiltin: Copy> {
    Builtin(TBuiltin),
    Plugin(&'a Entry),
}

/// Interleaves built-in sidebar pages with ordered plugin pages using each plugin's `position`.
/// Entries with `position: Some(pos)` are placed before built-in index `pos`; entries with
/// `position: None` follow after built-in pages in their relative order.
pub(super) fn merge_sidebar_pages_with_plugins<'a, TBuiltin: Copy>(
    builtins: &[TBuiltin],
    plugins: &[&'a Entry],
) -> Vec<MergedSidebarPage<'a, TBuiltin>> {
    if plugins.is_empty() {
        return builtins
            .iter()
            .copied()
            .map(MergedSidebarPage::Builtin)
            .collect();
    }
    let mut positioned: Vec<(usize, usize, &'a Entry)> = Vec::new();
    let mut appended: Vec<&'a Entry> = Vec::new();
    for (order_idx, &entry) in plugins.iter().enumerate() {
        if let Some(pos) = entry.position {
            positioned.push((pos, order_idx, entry));
        } else {
            appended.push(entry);
        }
    }
    positioned.sort_by_key(|&(pos, order_idx, _)| (pos, order_idx));

    let mut out = Vec::with_capacity(builtins.len().saturating_add(plugins.len()));
    let mut pos_iter = positioned.into_iter().peekable();
    for (builtin_idx, &builtin) in builtins.iter().enumerate() {
        while let Some(&(pos, _, entry)) = pos_iter.peek() {
            if pos <= builtin_idx {
                out.push(MergedSidebarPage::Plugin(entry));
                pos_iter.next();
            } else {
                break;
            }
        }
        out.push(MergedSidebarPage::Builtin(builtin));
    }
    for (_, _, entry) in pos_iter {
        out.push(MergedSidebarPage::Plugin(entry));
    }
    for entry in appended {
        out.push(MergedSidebarPage::Plugin(entry));
    }
    out
}

/// Maps a plugin `icon` name (from `PluginViewIcon`) to a bundled Hugeicon glyph name.
/// Falls back to `"PuzzleIcon"` for unknown, custom-SVG, or missing icons.
pub(crate) fn plugin_icon_glyph(name: Option<&str>) -> &'static str {
    match name.map(str::trim) {
        Some("alert") => "Alert02Icon",
        Some("bell") => "Notification01Icon",
        Some("branch") => "GitBranchIcon",
        Some("bug") => "Bug01Icon",
        Some("calendar") => "Calendar01Icon",
        Some("chart") => "ChartLineData01Icon",
        Some("check") => "Tick02Icon",
        Some("clock") => "Clock01Icon",
        Some("code") => "CodeIcon",
        Some("comment") => "Comment01Icon",
        Some("database") => "DatabaseIcon",
        Some("file") => "File01Icon",
        Some("flag") => "Flag01Icon",
        Some("folder") => "Folder01Icon",
        Some("globe") => "GlobeIcon",
        Some("info") => "InformationCircleIcon",
        Some("link") => "Link01Icon",
        Some("list") => "ListViewIcon",
        Some("lock") => "LockIcon",
        Some("mail") => "Mail01Icon",
        Some("play") => "PlayIcon",
        Some("plus") => "PlusSignIcon",
        Some("pull-request") => "GitPullRequestIcon",
        Some("reload") => "ArrowReloadHorizontalIcon",
        Some("rocket") => "RocketIcon",
        Some("search") => "Search01Icon",
        Some("settings") => "Settings01Icon",
        Some("sparkles") => "SparklesIcon",
        Some("star") => "StarIcon",
        Some("tag") => "Tag01Icon",
        Some("tool") => "Wrench01Icon",
        Some("trash") => "Delete02Icon",
        Some("user") => "UserIcon",
        _ => "PuzzleIcon",
    }
}

/// Evaluates `menu.item` `when` conditions for a menu place (`"project"` or `"session"`).
/// Mirrors `slotShows` + `PLUGIN_SLOTS['menu.item'].needs = ['in']` in `src/shared/plugin-slots.ts`.
pub(crate) fn menu_item_matches_place(entry: &Entry, place: &str) -> bool {
    let Some(places) = entry.when.get("in") else {
        return false;
    };
    if !places.iter().any(|candidate| candidate == place) {
        return false;
    }
    // Fail closed if the entry declares additional conditions not satisfied by this menu place.
    entry.when.keys().all(|key| key == "in")
}

/// Builds the upstream `PluginSlotSubject` JSON for a project menu click.
pub(crate) fn project_menu_subject(project_path: &str) -> Value {
    json!({
        "kind": "project",
        "path": project_path,
    })
}

/// Builds the upstream `PluginSlotSubject` JSON for a session menu click.
#[allow(dead_code)] // Helper for session menu callers (e.g. actions.rs).
pub(crate) fn session_menu_subject(session_id: &str) -> Value {
    json!({
        "kind": "session",
        "id": session_id,
    })
}

/// Builds the upstream `PluginSlotSubject` JSON for a window top-bar action click (`TOOLBAR_PLACE`).
pub(crate) fn window_action_subject() -> Value {
    json!({
        "kind": "window",
    })
}

/// Converts a plugin `sidebar.page` badge into an Activity bar corner badge (always blue / news).
pub(crate) fn plugin_activity_badge(badge: PluginBadge) -> super::activity_bar::ActivityBarBadge {
    match badge.activity_label() {
        Some(label) => super::activity_bar::ActivityBarBadge::Count { label, blue: true },
        None => super::activity_bar::ActivityBarBadge::Dot {
            tone: super::activity_bar::ActivityBadgeTone::Blue,
        },
    }
}

impl Workbench {
    /// Applies a `plugins.badges` host event payload to the sidebar plugin badge store.
    #[allow(dead_code)] // Entry point for host event routing (`plugins.badges`).
    pub(crate) fn apply_plugin_badges(&mut self, badges: &Value, cx: &mut Context<Self>) -> bool {
        let changed = self.sidebar.plugins.apply_badges_json(badges);
        if changed {
            cx.notify();
        }
        changed
    }

    pub(crate) fn clear_active_plugin_sidebar_page(&mut self) {
        self.sidebar.plugins.active_page_key = None;
    }

    pub(crate) fn set_active_plugin_sidebar_page(&mut self, key: Option<String>) {
        self.sidebar.plugins.active_page_key = key;
    }

    pub(super) fn is_plugin_sidebar_page_active(&self, key: &str) -> bool {
        self.page == Page::PluginView
            && !matches!(self.overlay, Some(Overlay::Settings))
            && self.sidebar.plugins.active_page_key.as_deref() == Some(key)
    }

    /// Collects ordered, enabled `sidebar.page` entries from the active host's market service
    /// (works identically in local and remote host windows).
    pub(super) fn ordered_sidebar_plugin_pages(&self) -> Vec<&Entry> {
        if self.live.is_none() {
            return Vec::new();
        }
        let entries: Vec<&Entry> = self.plugin_slots("sidebar.page").collect();
        self.sidebar.plugins.ordered_pages(&entries)
    }

    /// Collects enabled `topbar.action` entries from the active host's market service.
    pub(super) fn toolbar_plugin_entries(&self) -> Vec<&Entry> {
        if self.live.is_none() {
            return Vec::new();
        }
        self.plugin_slots("topbar.action").collect()
    }

    /// Collects matching `menu.item` entries for a project menu (empty only for No project).
    pub(super) fn project_menu_plugin_items(&self, project_path: &str) -> Vec<Entry> {
        if self.live.is_none() || project_path.trim().is_empty() {
            return Vec::new();
        }
        self.plugin_slots("menu.item")
            .filter(|entry| menu_item_matches_place(entry, "project"))
            .cloned()
            .collect()
    }

    /// Collects matching `menu.item` entries for a session menu (ready for `actions.rs` wiring).
    #[allow(dead_code)] // Helper for session context menu wiring in actions.rs.
    pub(crate) fn session_menu_plugin_items(&self, session_index: usize) -> Vec<Entry> {
        if self.live.is_none() {
            return Vec::new();
        }
        let Some(sess) = self.sessions.get(session_index) else {
            return Vec::new();
        };
        if !sess.session_available() || sess.live.session_key().is_none() {
            return Vec::new();
        }
        self.plugin_slots("menu.item")
            .filter(|entry| menu_item_matches_place(entry, "session"))
            .cloned()
            .collect()
    }

    /// Renders a single plugin `sidebar.page` row in Classic sidebar mode.
    pub(super) fn render_classic_plugin_page_row(
        &self,
        entry: &Entry,
        m: Metrics,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let active = self.is_plugin_sidebar_page_active(&entry.key);
        let hovered =
            matches!(&self.sidebar.hovered, Some(HoveredItem::PluginPage(k)) if k == &entry.key);
        let menu_open = matches!(&self.sidebar.popup,
            Some(SidebarPopup::PluginPageMenu { key, .. }) if key == &entry.key);
        let fg = if active || hovered || menu_open {
            t.c("shell-ink")
        } else {
            t.c("shell-row")
        };
        let key_hover = entry.key.clone();
        let key_click = entry.key.clone();
        let key_ctx = entry.key.clone();
        let entry_for_click = entry.clone();
        let badge = self.sidebar.plugins.badge_for(&entry.plugin_id, &entry.id);
        let badge_el = badge.map(|b| render_classic_plugin_badge(b, t));
        let title = SharedString::from(entry.title.clone());
        let tip = entry
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(|d| SharedString::from(format!("{} · {d}", entry.plugin_name)));

        row()
            .id(SharedString::from(format!("top-nav-plugin:{}", entry.key)))
            .role(Role::Button)
            .aria_label(title.clone())
            .w_full()
            .h(m.row_h)
            .mt(m.nav_gap)
            .px(m.row_pad)
            .gap(m.snap(8.0))
            .rounded(px(crate::settings::themes::radius(
                "sidebar-item-radius",
                ROW_RADIUS,
            )))
            .flex_shrink_0()
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .text_color(fg)
            .when(active, |el| {
                el.bg(t.c("shell-select"))
                    .font_weight(crate::ui::text_medium(&title))
            })
            .hover(|s| s.text_color(t.c("shell-ink")))
            .when_some(tip, |el, text| {
                el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            })
            .when(!active && menu_open, |el| el.bg(t.c("shell-hover")))
            .when(!active && !menu_open && hovered, |el| {
                el.child(self.sidebar.nav_fill.target())
            })
            .on_hover(cx.listener(move |this, &over, _, cx| {
                this.set_hovered(HoveredItem::PluginPage(key_hover.clone()), over, cx);
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.hide_archives();
                this.sidebar.plugins.active_page_key = Some(key_click.clone());
                this.invoke_plugin_slot(entry_for_click.clone(), Value::Null, window, cx);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar.popup = Some(SidebarPopup::PluginPageMenu {
                        key: key_ctx.clone(),
                        pos: ev.position,
                    });
                    cx.notify();
                }),
            )
            .child(
                row()
                    .size(px(16.))
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(plugin_icon_glyph(entry.icon.as_deref()), 16., fg)),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .children(badge_el)
    }

    /// Renders matching plugin `menu.item` rows inside `SidebarPopup::Project`.
    pub(super) fn render_project_plugin_menu_items(
        &self,
        project_path: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let items = self.project_menu_plugin_items(project_path);
        if items.is_empty() {
            return Vec::new();
        }
        let t = self.theme;
        let mut out: Vec<AnyElement> = Vec::new();
        out.push(
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(8.))
                .my(px(5.))
                .child(
                    div()
                        .w_full()
                        .h(px(1.))
                        .bg(t.c("border-subtle"))
                        .opacity(0.7),
                )
                .into_any_element(),
        );

        let expanded = self.sidebar.plugins.project_menu_expanded;
        if items.len() <= INLINE_MENU_FITS || expanded {
            for entry in items {
                out.push(self.render_plugin_menu_item_row(entry, project_path, cx));
            }
            return out;
        }

        // More than FITS (3): show first INLINE_MENU_FITS or collapse all behind "More from plugins"
        // matching upstream `MenuActions` (`actions.length <= FITS ? <Items/> : <Submenu/>`).
        let more_label = t.tr("More from plugins", "更多插件操作");
        let count_text = items.len().to_string();
        out.push(
            crate::ui::test_target(row(), "proj-menu-plugins-more")
                .id("proj-menu-plugins-more")
                .role(Role::Button)
                .aria_label(more_label)
                .aria_expanded(false)
                .w_full()
                .flex_shrink_0()
                .h(px((30. * t.ui_scale()).round().max(24.)))
                .px(px(8.))
                .gap(px(10.))
                .rounded(crate::ui::menu_item_radius())
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar.plugins.project_menu_expanded = true;
                    cx.notify();
                }))
                .child(
                    row()
                        .size(px(16.))
                        .justify_center()
                        .flex_shrink_0()
                        .child(icon("PuzzleIcon", 16., t.c("shell-muted"))),
                )
                .child(div().flex_1().min_w_0().truncate().child(more_label))
                .child(
                    div()
                        .ml_auto()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(count_text),
                )
                .child(icon("ArrowRight01Icon", 13.5, t.c("shell-faint")))
                .into_any_element(),
        );
        out
    }

    fn render_plugin_menu_item_row(
        &self,
        entry: Entry,
        project_path: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let glyph = plugin_icon_glyph(entry.icon.as_deref());
        let title = SharedString::from(entry.title.clone());
        let from = SharedString::from(entry.plugin_name.clone());
        let tip = entry
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(|d| SharedString::from(d.to_owned()));
        let row_id = SharedString::from(format!("proj-plugin-item:{}", entry.key));
        let path_owned = project_path.to_owned();

        row()
            .id(row_id)
            .role(Role::Button)
            .aria_label(title.clone())
            .w_full()
            .flex_shrink_0()
            .h(px((30. * t.ui_scale()).round().max(24.)))
            .px(px(8.))
            .gap(px(10.))
            .rounded(crate::ui::menu_item_radius())
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("shell-hover")))
            .when_some(tip, |el, text| {
                el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_sidebar_popups(cx);
                let subject = project_menu_subject(&path_owned);
                this.invoke_plugin_slot(entry.clone(), subject, window, cx);
            }))
            .child(
                row()
                    .size(px(16.))
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(glyph, 16., t.c("shell-muted"))),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(
                div()
                    .ml_auto()
                    .flex_shrink_0()
                    .max_w(px(76.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(t.c("shell-faint"))
                    .child(from),
            )
            .into_any_element()
    }
}

fn render_classic_plugin_badge(badge: PluginBadge, t: Theme) -> Div {
    match badge.classic_label() {
        Some(text) => div().ml_auto().flex_shrink_0().child(
            row()
                .min_w(px(16.))
                .h(px(16.))
                .px(px(5.))
                .rounded_full()
                .bg(t.c("shell-accent"))
                .justify_center()
                .text_size(px(10.5))
                .line_height(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("on-fill"))
                .child(text),
        ),
        None => div().ml_auto().flex_shrink_0().child(
            row()
                .size(px(16.))
                .justify_center()
                .child(div().size(px(6.5)).rounded_full().bg(t.c("shell-accent"))),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample_entry(
        plugin_id: &str,
        id: &str,
        slot: &str,
        icon: Option<&str>,
        when: BTreeMap<String, Vec<String>>,
    ) -> Entry {
        Entry {
            plugin_id: plugin_id.into(),
            plugin_name: format!("Plugin {plugin_id}"),
            slot: slot.into(),
            id: id.into(),
            key: format!("plugin:{plugin_id}:{id}"),
            title: format!("Title {id}"),
            description: Some(format!("Desc {id}")),
            icon: icon.map(str::to_owned),
            view: (slot == "sidebar.page").then(|| format!("{id}-view")),
            when,
            shown: true,
            offered: false,
            ..Default::default()
        }
    }

    #[test]
    fn plugin_badges_parse_cap_and_dedupe_updates() {
        assert_eq!(PluginBadge::from_json(&json!(true)), Some(PluginBadge::Dot));
        assert_eq!(PluginBadge::from_json(&json!(false)), None);
        assert_eq!(PluginBadge::from_json(&json!(0)), None);
        assert_eq!(
            PluginBadge::from_json(&json!(7)),
            Some(PluginBadge::Count(7))
        );
        assert_eq!(
            PluginBadge::from_json(&json!(1_500_000)),
            Some(PluginBadge::Count(MAX_PLUGIN_BADGE))
        );
        assert_eq!(
            PluginBadge::Count(120).classic_label().as_deref(),
            Some("99+")
        );
        assert_eq!(
            PluginBadge::Count(12).activity_label().as_deref(),
            Some("9+")
        );
        assert_eq!(PluginBadge::Dot.activity_label(), None);

        let mut state = State::default();
        let payload = json!({
            "badges": {
                "acme.notes": {
                    "inbox": 4,
                    "feed": true,
                    "zero": 0
                }
            }
        });
        assert!(state.apply_badges_json(&payload));
        // Applying the same payload again reports no change.
        assert!(!state.apply_badges_json(&payload));
        assert_eq!(
            state.badge_for("acme.notes", "inbox"),
            Some(PluginBadge::Count(4))
        );
        assert_eq!(
            state.badge_for("acme.notes", "feed"),
            Some(PluginBadge::Dot)
        );
        assert_eq!(state.badge_for("acme.notes", "zero"), None);
    }

    #[test]
    fn plugin_page_visibility_uses_entry_shown_and_position_ordering() {
        let mut a = sample_entry("p1", "a", "sidebar.page", Some("sparkles"), BTreeMap::new());
        a.position = Some(2);
        let mut b = sample_entry("p2", "b", "sidebar.page", Some("database"), BTreeMap::new());
        b.position = Some(0);
        b.shown = false;
        let mut c = sample_entry("p3", "c", "sidebar.page", None, BTreeMap::new());
        c.position = Some(1);
        let entries = [&a, &b, &c];

        let mut state = State::default();
        // Ordered directly by `entry.position`: b(0), c(1), a(2).
        assert_eq!(
            state
                .ordered_pages(&entries)
                .iter()
                .map(|e| e.key.as_str())
                .collect::<Vec<_>>(),
            vec!["plugin:p2:b", "plugin:p3:c", "plugin:p1:a"]
        );
        // Visibility reads `entry.shown` directly.
        assert!(!state.is_entry_hidden(&a));
        assert!(state.is_entry_hidden(&b));
        assert!(!state.is_entry_hidden(&c));

        // Toggling overrides visibility immediately.
        assert!(!state.toggle_entry_hidden(&b));
        assert!(!state.is_entry_hidden(&b));
        state.set_page_hidden("plugin:p2:b", true);
        assert!(state.is_entry_hidden(&b));

        // Interleaving with built-in pages respects `entry.position`.
        let merged =
            merge_sidebar_pages_with_plugins(&["overview", "artifacts", "usage"], &[&c, &a]);
        let labels: Vec<&str> = merged
            .iter()
            .map(|item| match item {
                MergedSidebarPage::Builtin(b) => *b,
                MergedSidebarPage::Plugin(e) => e.id.as_str(),
            })
            .collect();
        assert_eq!(labels, vec!["overview", "c", "artifacts", "a", "usage"]);

        // Drag reorder among visible [c, a] preserves hidden slot b.
        state.page_order = vec![
            "plugin:p2:b".into(),
            "plugin:p3:c".into(),
            "plugin:p1:a".into(),
        ];
        assert!(state.reorder_visible_pages(&["plugin:p3:c".into(), "plugin:p1:a".into()], 0, 1));
        assert_eq!(
            state.page_order,
            vec!["plugin:p2:b", "plugin:p1:a", "plugin:p3:c"]
        );
    }

    #[test]
    fn menu_item_place_matching_and_subjects_follow_slot_contract() {
        let mut when_proj = BTreeMap::new();
        when_proj.insert("in".into(), vec!["project".into()]);
        let proj_item = sample_entry(
            "p1",
            "open-pr",
            "menu.item",
            Some("pull-request"),
            when_proj,
        );
        assert!(menu_item_matches_place(&proj_item, "project"));
        assert!(!menu_item_matches_place(&proj_item, "session"));

        // Missing `in` condition fails closed.
        let empty = sample_entry("p1", "bad", "menu.item", None, BTreeMap::new());
        assert!(!menu_item_matches_place(&empty, "project"));

        // Extra unsatisfied condition fails closed.
        let mut extra = BTreeMap::new();
        extra.insert("in".into(), vec!["project".into()]);
        extra.insert("hosts".into(), vec!["example.com".into()]);
        let restricted = sample_entry("p1", "extra", "menu.item", None, extra);
        assert!(!menu_item_matches_place(&restricted, "project"));

        assert_eq!(
            project_menu_subject("/work/kettu"),
            json!({ "kind": "project", "path": "/work/kettu" })
        );
        assert_eq!(
            session_menu_subject("sess-42"),
            json!({ "kind": "session", "id": "sess-42" })
        );
        assert_eq!(
            plugin_icon_glyph(Some("pull-request")),
            "GitPullRequestIcon"
        );
        assert_eq!(plugin_icon_glyph(Some("unknown-icon")), "PuzzleIcon");
        assert_eq!(plugin_icon_glyph(None), "PuzzleIcon");
    }
}
