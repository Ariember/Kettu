use crate::Workbench;
use gpui::Context;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct State {
    holding: bool,
    stop_token: Option<u32>,
}

fn default_stop_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "Control+Alt+Command+."
    } else {
        "Control+Alt+Shift+."
    }
}

impl Workbench {
    pub(crate) fn configured_stop_shortcut(&self) -> &str {
        let value = self.settings.computer_stop_shortcut.as_str();
        if value.is_empty() {
            default_stop_shortcut()
        } else {
            value
        }
    }

    pub(crate) fn has_desktop_viewers(&self) -> bool {
        self.live_sharing
            .snapshot
            .as_ref()
            .is_some_and(|s| s.viewer_count > 0 || s.controller.is_some())
    }

    pub(crate) fn computer_stop_shortcut(&self) -> Option<&str> {
        (self.live_settings.computer.holding || self.has_desktop_viewers())
            .then(|| self.configured_stop_shortcut())
    }

    pub(crate) fn stop_computer_use(&mut self, cx: &mut Context<Self>) {
        if self.has_desktop_viewers() {
            self.stop_live_sharing(cx);
        }
        if self.live_settings.computer.holding && self.live_settings.computer.stop_token.is_none() {
            self.live_settings.computer.stop_token = self.send_service(
                "settings",
                self.active,
                json!({"action":"stopComputer"}),
                cx,
            );
            if self.live_settings.computer.stop_token.is_none() {
                self.notice(
                    self.theme
                        .tr("Could not stop computer use.", "未能停止电脑操作。"),
                    cx,
                );
            }
        }
    }

    pub(super) fn receive_computer_status(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_settings.computer;
        if token == 0 {
            let Ok(value) = result else {
                return false;
            };
            if value["event"] != "computerHold" {
                return false;
            }
            let Some(held) = value["held"].as_bool() else {
                return false;
            };
            state.holding = held;
        } else if state.stop_token == Some(token) {
            state.stop_token = None;
            if !matches!(result,Ok(value) if value["stopped"] == true) {
                self.notice(
                    self.theme
                        .tr("Could not stop computer use.", "未能停止电脑操作。"),
                    cx,
                );
            }
        } else {
            return false;
        }
        cx.notify();
        true
    }
}
