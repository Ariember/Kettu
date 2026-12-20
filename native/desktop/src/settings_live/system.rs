//! Local-only requests which must not travel through the public settings catalog.
pub(crate) mod desktop_update;
pub(crate) mod diagnostics;
mod extensions;
pub(crate) mod fleet;
mod installed;
pub(crate) mod network;
mod plugin_updates;
mod release_notes;
mod star;
use crate::Workbench;
use gpui::{Context, Window};
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct State {
    star: star::State,
    notes: Option<release_notes::Dialog>,
    pub(crate) network: [network::Network; 2],
    pub(crate) fleet: fleet::State,
    pub(crate) desktop_update: desktop_update::State,
    pub(crate) diagnostics: diagnostics::State,
    pub(crate) system: Option<String>,
    system_token: Option<u32>,
    system_failed: bool,
    pub(crate) extensions: extensions::State,
    pub(crate) installed: installed::State,
    pub(crate) plugin_updates: plugin_updates::State,
}

impl Workbench {
    pub(crate) fn ensure_system_name(&mut self, cx: &mut Context<Self>) {
        let status = &self.live_settings.system;
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || status.system.is_some()
            || status.system_token.is_some()
            || status.system_failed
        {
            return;
        }
        let token = self.send_service("settings", self.active, json!({"action":"systemName"}), cx);
        self.live_settings.system.system_token = token;
        self.live_settings.system.system_failed = token.is_none();
    }

    pub(super) fn receive_system_settings(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.receive_network_preference(token, result, cx) {
            return true;
        }
        if self.receive_diagnostic_reply(token, result, window, cx) {
            return true;
        }
        if self.receive_release_notes(token, result, cx) {
            return true;
        }
        if self.receive_desktop_update(token, result, window, cx) {
            return true;
        }
        if self.receive_installed_edit(token, result, cx) {
            return true;
        }
        if self.receive_plugin_change(token, result, cx) {
            return true;
        }
        if self.receive_extension_summary(token, result, cx) {
            return true;
        }
        let state = &mut self.live_settings.system;
        if state.system_token == Some(token) {
            state.system_token = None;
            state.system = result
                .as_ref()
                .ok()
                .and_then(|v| v["system"].as_str())
                .filter(|name| {
                    !name.is_empty() && name.len() <= 256 && !name.contains(char::is_control)
                })
                .map(str::to_owned);
            state.system_failed = state.system.is_none();
        } else {
            return false;
        }
        cx.notify();
        true
    }
}
