//! Interactive 4-column `tray.widget` panel state, caching, and actions.
//!
//! Parses `self.settings.tray_widgets` into typed widgets with a cache so
//! frame renders never re-parse JSON, and routes every widget action through
//! real `Workbench` services (including `plugin_slots("tray.widget")`,
//! `plugin_slot_items`, and `invoke_plugin_slot`).
pub(crate) mod model;
mod view;

use self::model::{
    PresetId, WidgetItem, WidgetKind, add_widget, cycle_widget_size, move_widget, read_widgets,
    remove_widget, write_widgets,
};
use crate::{
    Page, Workbench,
    settings::{ColorMode, SectionId},
};
use gpui::{Context, KeyDownEvent, Window};
use serde_json::{Value, json};
use std::cell::RefCell;

#[derive(Default)]
struct ParsedCache {
    source: Vec<Value>,
    explicit_empty: bool,
    items: Vec<WidgetItem>,
    ready: bool,
}

#[derive(Default)]
pub(crate) struct State {
    open: bool,
    editing: bool,
    drawer_open: bool,
    usage_week: bool,
    explicit_empty: bool,
    cache: RefCell<ParsedCache>,
}

impl State {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.editing = false;
        self.drawer_open = false;
    }

    /// Returns parsed widgets without re-parsing JSON when `raw` has not changed.
    pub(super) fn resolved_widgets(&self, raw: &[Value]) -> Vec<WidgetItem> {
        let mut cache = self.cache.borrow_mut();
        if !cache.ready
            || cache.explicit_empty != self.explicit_empty
            || cache.source.as_slice() != raw
        {
            cache.source = raw.to_vec();
            cache.explicit_empty = self.explicit_empty;
            cache.items = read_widgets(raw, !self.explicit_empty);
            cache.ready = true;
        }
        cache.items.clone()
    }
}

impl Workbench {
    pub(crate) fn is_tray_panel_open(&self) -> bool {
        self.live_settings.desktop.widgets.is_open()
    }

    pub(crate) fn open_tray_panel(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        self.live_settings.desktop.widgets.open = true;
        if self.live.is_some() && self.services_ready() {
            self.ensure_live_usage_loaded(cx);
            self.ensure_live_routines_loaded(cx);
            if self.live_hosts.incoming.needs_load() {
                self.load_live_hosting(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn close_tray_panel(&mut self, cx: &mut Context<Self>) {
        if !self.live_settings.desktop.widgets.open {
            return;
        }
        self.live_settings.desktop.widgets.close();
        cx.notify();
    }

    pub(crate) fn toggle_tray_panel(&mut self, cx: &mut Context<Self>) {
        if self.is_tray_panel_open() {
            self.close_tray_panel(cx);
        } else {
            self.open_tray_panel(cx);
        }
    }

    /// Handles keyboard shortcuts while the tray panel is visible.
    pub(crate) fn handle_tray_panel_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_tray_panel_open() {
            return false;
        }
        let stroke = &event.keystroke;
        if stroke.key.as_str() == "escape"
            && !stroke.modifiers.control
            && !stroke.modifiers.platform
            && !stroke.modifiers.alt
            && !stroke.modifiers.shift
        {
            let state = &mut self.live_settings.desktop.widgets;
            if state.drawer_open {
                state.drawer_open = false;
            } else if state.editing {
                state.editing = false;
            } else {
                state.close();
            }
            cx.notify();
            return true;
        }
        let primary_mod = if cfg!(target_os = "macos") {
            stroke.modifiers.platform && !stroke.modifiers.control
        } else {
            stroke.modifiers.control && !stroke.modifiers.platform
        };
        if primary_mod && !stroke.modifiers.alt && !stroke.modifiers.shift {
            match stroke.key.as_str() {
                "n" => {
                    self.close_tray_panel(cx);
                    self.new_session(self.new_session_shortcut_project(), window, cx);
                    return true;
                }
                "o" => {
                    self.close_tray_panel(cx);
                    window.activate_window();
                    return true;
                }
                "," => {
                    self.close_tray_panel(cx);
                    self.navigate(Page::Settings, window, cx);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn save_tray_widgets(&mut self, next: Vec<WidgetItem>, cx: &mut Context<Self>) {
        self.live_settings.desktop.widgets.explicit_empty = next.is_empty();
        self.settings.tray_widgets = write_widgets(&next);
        self.sync_live_settings(cx);
        cx.notify();
    }

    pub(super) fn add_tray_widget(&mut self, kind: WidgetKind, cx: &mut Context<Self>) {
        let current = self
            .live_settings
            .desktop
            .widgets
            .resolved_widgets(&self.settings.tray_widgets);
        let next = add_widget(&current, kind);
        self.save_tray_widgets(next, cx);
    }

    pub(super) fn remove_tray_widget(&mut self, kind: &WidgetKind, cx: &mut Context<Self>) {
        let current = self
            .live_settings
            .desktop
            .widgets
            .resolved_widgets(&self.settings.tray_widgets);
        let next = remove_widget(&current, kind);
        self.save_tray_widgets(next, cx);
    }

    pub(super) fn cycle_tray_widget_size(&mut self, kind: &WidgetKind, cx: &mut Context<Self>) {
        let current = self
            .live_settings
            .desktop
            .widgets
            .resolved_widgets(&self.settings.tray_widgets);
        let next = cycle_widget_size(&current, kind);
        self.save_tray_widgets(next, cx);
    }

    pub(super) fn move_tray_widget(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        let current = self
            .live_settings
            .desktop
            .widgets
            .resolved_widgets(&self.settings.tray_widgets);
        let next = move_widget(&current, index, delta);
        self.save_tray_widgets(next, cx);
    }

    pub(super) fn apply_tray_preset(&mut self, preset: PresetId, cx: &mut Context<Self>) {
        self.save_tray_widgets(preset.items(), cx);
    }

    pub(super) fn cycle_tray_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.color_mode = match self.settings.color_mode {
            ColorMode::System => ColorMode::Light,
            ColorMode::Light => ColorMode::Dark,
            ColorMode::Dark => ColorMode::System,
        };
        self.apply_theme(window, cx);
        self.sync_live_settings(cx);
        cx.notify();
    }

    pub(super) fn toggle_tray_remote(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.settings.remote_access = !self.settings.remote_access;
            cx.notify();
            return;
        }
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let enabled = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .is_some_and(|s| s.enabled);
        if enabled {
            self.stop_live_hosting(cx);
        } else {
            self.start_live_hosting(cx);
        }
    }

    pub(super) fn cycle_tray_prevent_sleep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .map(|s| s.prevent_sleep.as_str())
            .unwrap_or("off");
        let next = next_prevent_sleep(current);
        if self.live_hosts.incoming.snapshot.is_none() {
            self.close_tray_panel(cx);
            self.open_remote_access_settings(window, cx);
            return;
        }
        self.configure_hosting("preventSleep", json!(next), None, cx);
    }

    pub(super) fn open_tray_setting_section(
        &mut self,
        section: SectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tray_panel(cx);
        self.settings.open_section(section);
        self.navigate(Page::Settings, window, cx);
    }
}

pub(super) fn next_prevent_sleep(current: &str) -> &'static str {
    match current {
        "off" => "ac",
        "ac" => "always",
        _ => "off",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_widget_cache_reuses_parsed_items_and_tracks_explicit_empty() {
        let mut state = State::default();
        assert_eq!(state.resolved_widgets(&[]), PresetId::Balanced.items());

        let custom = write_widgets(&PresetId::Compact.items());
        assert_eq!(state.resolved_widgets(&custom), PresetId::Compact.items());
        // Second call with identical slice hits cache.
        assert_eq!(state.resolved_widgets(&custom), PresetId::Compact.items());

        state.explicit_empty = true;
        assert!(state.resolved_widgets(&[]).is_empty());
    }

    #[test]
    fn prevent_sleep_cycles_off_ac_always() {
        assert_eq!(next_prevent_sleep("off"), "ac");
        assert_eq!(next_prevent_sleep("ac"), "always");
        assert_eq!(next_prevent_sleep("always"), "off");
        // Upstream cycles from index -1 when a stored value is unrecognized.
        assert_eq!(next_prevent_sleep("unknown"), "off");
    }
}
