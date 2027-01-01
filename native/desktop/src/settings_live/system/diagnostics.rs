//! Log controls are local-only. The host owns the detailed-record window and
//! the debug inspector. GPUI owns the restart prompts.
use crate::{Workbench, actions::Overlay, settings::SectionId};
use gpui::{Context, PromptButton, PromptLevel, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{ffi::OsString, path::PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) failed: bool,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) verbose_until: u64,
    pub(crate) inspector_port: Option<u16>,
    pub(crate) debug_failed: bool,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) status: Option<Status>,
    pub(crate) pending: Option<(u32, &'static str)>,
    pub(crate) failed: bool,
    refresh: bool,
    pub(crate) restarting: bool,
    clock: Option<gpui::Task<()>>,
}

impl Workbench {
    pub(crate) fn ensure_diagnostics(&mut self, cx: &mut Context<Self>) {
        let state = &self.live_settings.system.diagnostics;
        if self.live.is_some()
            && !self.is_remote_workspace()
            && state.status.is_none()
            && !state.failed
            && state.pending.is_none()
        {
            self.request_diagnostics("status", json!({}), cx);
        }
    }

    pub(crate) fn request_diagnostics(
        &mut self,
        command: &'static str,
        mut payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() || !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Connect to the local service to manage logs.",
                    "连接本机服务后可管理日志。",
                ),
                cx,
            );
            return;
        }
        if self.live_settings.system.diagnostics.pending.is_some() {
            return;
        }
        payload["action"] = json!("diagnostics");
        payload["command"] = json!(command);
        let token = self.send_service("settings", self.active, payload, cx);
        let state = &mut self.live_settings.system.diagnostics;
        state.pending = token.map(|token| (token, command));
        state.failed = token.is_none();
        cx.notify();
    }

    pub(crate) fn diagnostics_changed(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.system.diagnostics;
        if state.pending.is_some() {
            state.refresh = true;
        } else {
            self.request_diagnostics("status", json!({}), cx);
        }
    }

    pub(crate) fn watch_diagnostics_clock(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.system.diagnostics;
        if state
            .status
            .as_ref()
            .is_none_or(|status| status.verbose_until == 0)
        {
            return;
        }
        if state.clock.is_none() {
            state.clock = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(60))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.live_settings.system.diagnostics.clock = None;
                    if this.overlay == Some(Overlay::Settings)
                        && this.settings.section == SectionId::Advanced
                    {
                        cx.notify();
                    }
                });
            }));
        }
    }

    pub(crate) fn request_settings_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.live_settings.system.diagnostics;
        if self.live.is_none()
            || self.is_remote_workspace()
            || !self.services_ready()
            || state.pending.is_some()
            || state.restarting
            || self.live_settings.close_prompt
        {
            return;
        }
        let t = self.theme;
        // The exit guard checks this workbench's drafts and writes. Other windows
        // have independent editors, so their loss needs its own confirmation.
        if cx.windows().len() <= 1 {
            self.restart_with_exit_guard(false, window, cx);
            return;
        }
        let choice = window.prompt(
            PromptLevel::Warning,
            t.tr("Restart Oinas?", "重启 Oinas？"),
            Some(t.tr(
                "Restarting closes all windows. Unsaved changes in other windows will be lost.",
                "重启会关闭所有窗口，其他窗口中未保存的修改将丢失。",
            )),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.setting("advanced.restart.button")),
            ],
            cx,
        );
        self.live_settings.close_prompt = true;
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = matches!(choice.await, Ok(1));
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    this.live_settings.close_prompt = false;
                    if confirmed
                        && this.overlay == Some(Overlay::Settings)
                        && this.settings.section == SectionId::Advanced
                    {
                        this.restart_with_exit_guard(false, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    pub(crate) fn confirm_debug_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() {
            self.notice(
                self.theme.setting("advanced.debugMode.localOnlyGeneric"),
                cx,
            );
            return;
        }
        let state = &self.live_settings.system.diagnostics;
        if state.pending.is_some() || state.restarting || self.live_settings.close_prompt {
            return;
        }
        let Some(status) = &state.status else {
            return;
        };
        if status.inspector_port.is_some() {
            self.restart_with_exit_guard(false, window, cx);
            return;
        }
        let t = self.theme;
        let choice = window.prompt(
            PromptLevel::Warning,
            t.setting("advanced.debugMode.confirm.title"),
            Some(t.setting("advanced.debugMode.confirm.body")),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.setting("advanced.debugMode.confirm.action")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if !matches!(choice.await, Ok(1)) {
                return;
            }
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    if this.overlay == Some(Overlay::Settings)
                        && this.settings.section == SectionId::Advanced
                    {
                        this.restart_with_exit_guard(true, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    pub(in crate::settings_live) fn prepare_local_restart(
        &mut self,
        debug: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || self.live.is_none() || !self.services_ready() {
            return;
        }
        if debug {
            self.request_diagnostics("prepareDebug", json!({}), cx);
        } else {
            self.restart_desktop(false, cx);
        }
    }

    fn restart_desktop(&mut self, debug: bool, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || self.live.is_none() || !self.services_ready() {
            return;
        }
        let mut args = vec![OsString::from("--live")];
        if debug {
            args.push(OsString::from("--debug-run"));
        }
        self.live_settings.system.diagnostics.restarting = true;
        cx.set_restart_arguments(args);
        cx.restart();
    }

    pub(super) fn receive_diagnostic_reply(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_settings.system.diagnostics;
        let Some((_, command)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        let status = result
            .as_ref()
            .ok()
            .and_then(|value| serde_json::from_value::<Status>(value.clone()).ok())
            .filter(|s| {
                !s.failed
                    && s.folder
                        .as_ref()
                        .is_some_and(|path| path.is_absolute() && path.ends_with("logs"))
            });
        state.failed = status.is_none();
        if let Some(status) = status {
            state.status = Some(status);
            state.clock = None;
        }
        if state.failed {
            self.notice(
                self.theme
                    .tr("Could not complete the log request.", "日志操作未能完成。"),
                cx,
            );
        } else if command == "prepareDebug" {
            self.restart_desktop(true, cx);
        } else if command == "delete" {
            self.notice(self.theme.setting("advanced.detailedRecords.deleted"), cx);
        }
        let state = &mut self.live_settings.system.diagnostics;
        if state.pending.is_none() && std::mem::take(&mut state.refresh) {
            self.request_diagnostics("status", json!({}), cx);
        }
        cx.notify();
        true
    }
}
