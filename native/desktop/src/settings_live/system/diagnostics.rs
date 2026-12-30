//! Diagnostic controls are local-only. The host owns recording lifetimes and
//! prepares a read-only report. GPUI owns the save dialog and restart prompts.
use crate::{
    Page, Workbench,
    actions::Overlay,
    settings::{SectionId, SubPage},
};
use gpui::{
    AppContext, Context, Entity, FocusHandle, PromptButton, PromptLevel, Subscription, Window,
};
use gpui_component::input::TextareaState;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub(crate) mod screenshot;

const MAX_ZIP: usize = 8 * 1024 * 1024;
pub(crate) const PREVIEW_PAGE: usize = 4096;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) failed: bool,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) verbose_until: u64,
    pub(crate) recording_until: u64,
    pub(crate) recorded: bool,
    pub(crate) inspector_port: Option<u16>,
    pub(crate) debug_failed: bool,
}

#[derive(Deserialize)]
pub(crate) struct ReportFile {
    pub(crate) path: String,
    pub(crate) size: usize,
}

#[derive(Deserialize)]
pub(crate) struct Report {
    pub(crate) id: u64,
    pub(crate) files: Vec<ReportFile>,
    #[serde(default, rename = "localOnly")]
    pub(crate) local_only: bool,
    #[serde(default, rename = "canSubmit")]
    pub(crate) can_submit: bool,
    #[serde(default)]
    pub(crate) approval: Option<String>,
    pub(crate) size: usize,
}

#[derive(Default, Deserialize)]
pub(crate) struct Preview {
    pub(crate) text: String,
    pub(crate) more: bool,
    pub(crate) approval: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Extras {
    pub(crate) titles: bool,
    pub(crate) messages: bool,
    pub(crate) verbose: bool,
}

impl Extras {
    pub(crate) fn private(self) -> bool {
        self.titles || self.messages
    }
}

pub(crate) struct Editor {
    pub(crate) focus: FocusHandle,
    previous: Option<FocusHandle>,
    pub(crate) description: Entity<TextareaState>,
    pub(crate) range: &'static str,
    pub(crate) extras: Extras,
    #[cfg(windows)]
    pub(crate) screenshot: screenshot::Choice,
    pub(crate) submitted: Option<String>,
    save_when_ready: bool,
    submit_when_ready: bool,
    _observe: Subscription,
    pub(crate) report: Option<Report>,
    pub(crate) selected: usize,
    pub(crate) offset: usize,
    pub(crate) preview: Option<Preview>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) status: Option<Status>,
    pub(crate) editor: Option<Editor>,
    pub(crate) pending: Option<(u32, &'static str)>,
    pub(crate) failed: bool,
    refresh: bool,
    auto_report: bool,
    detached: bool,
    drop_after_reply: Option<u64>,
    pub(crate) restarting: bool,
    clock: Option<gpui::Task<()>>,
}

pub(crate) fn save_report_zip(path: &Path, data: &str) -> io::Result<()> {
    if path
        .extension()
        .is_none_or(|extension| !extension.eq_ignore_ascii_case("zip"))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let bytes = crate::base64::decode_base64(data, MAX_ZIP)
        .filter(|data| data.starts_with(b"PK\x03\x04"))
        .ok_or(io::ErrorKind::InvalidData)?;
    crate::export::save_bytes(path, &bytes)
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
                    "Connect to the local service to use diagnostics.",
                    "连接本机服务后可使用诊断功能。",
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

    pub(crate) fn diagnostics_changed(
        &mut self,
        auto_report: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_settings.system.diagnostics;
        state.auto_report |= auto_report;
        if state.pending.is_some() {
            state.refresh = true;
        } else {
            self.request_diagnostics("status", json!({}), cx);
        }
    }

    pub(crate) fn show_problem_report(
        &mut self,
        recording: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay != Some(Overlay::Settings) {
            self.navigate(Page::Settings, window, cx);
        }
        self.clear_report_editor(cx);
        if self.live.is_some() && !self.is_remote_workspace() && self.settings.use_kettu_cloud {
            self.load_live_account(cx);
        }
        if self.settings.section != SectionId::Advanced {
            self.settings.open_section(SectionId::Advanced);
        }
        self.settings.subpage = Some(SubPage::ProblemReport);
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        let t = self.theme;
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 7)
                .placeholder(t.setting("report:whatPlaceholder"))
                .default_value(if recording {
                    t.setting("report:prefill.recording")
                } else {
                    ""
                })
        });
        let observe = cx.observe(&description, |_, _, cx| cx.notify());
        description.update(cx, |state, cx| state.focus(window, cx));
        self.live_settings.system.diagnostics.editor = Some(Editor {
            focus,
            previous,
            description,
            _observe: observe,
            save_when_ready: false,
            submit_when_ready: false,
            #[cfg(windows)]
            screenshot: screenshot::Choice::Off,
            submitted: None,
            range: if recording { "recording" } else { "hour" },
            extras: Extras {
                verbose: recording,
                ..Extras::default()
            },
            report: None,
            selected: 0,
            offset: 0,
            preview: None,
        });
        cx.notify();
    }

    pub(crate) fn report_dialog_open(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.subpage == Some(SubPage::ProblemReport)
            && self.live_settings.system.diagnostics.editor.is_some()
    }

    pub(crate) fn dismiss_report_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.report_dialog_open() {
            return false;
        }
        let Some(editor) = self.live_settings.system.diagnostics.editor.as_ref() else {
            return false;
        };
        if editor.description.read(cx).is_composing() {
            return true;
        }
        if let Some(previous) = editor.previous.as_ref() {
            previous.focus(window, cx);
        }
        self.clear_report_editor(cx);
        true
    }

    pub(crate) fn cycle_report_dialog(
        &self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.report_dialog_open() {
            return false;
        }
        let Some(editor) = self.live_settings.system.diagnostics.editor.as_ref() else {
            return false;
        };
        if backward {
            window.focus_prev(cx)
        } else {
            window.focus_next(cx)
        }
        if !editor.focus.contains_focused(window, cx) {
            editor.focus.focus(window, cx);
            window.focus_next(cx);
        }
        true
    }

    pub(crate) fn clear_report_editor(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.system.diagnostics;
        if let Some(editor) = state.editor.take() {
            if let Some((_, command)) = state.pending {
                state.detached = matches!(command, "prepare" | "archive" | "preview" | "submit");
                if let Some(report) = editor.report {
                    state.drop_after_reply = Some(report.id);
                }
            } else if let Some(report) = editor.report {
                self.request_diagnostics("drop", json!({"id":report.id}), cx);
            }
            if self.settings.subpage == Some(SubPage::ProblemReport) {
                self.settings.subpage = None;
            }
            cx.notify();
        }
    }

    fn build_prepare_payload(&mut self, cx: &mut Context<Self>) -> Option<Value> {
        let editor = self.live_settings.system.diagnostics.editor.as_ref()?;
        if editor.description.read(cx).is_composing() {
            return None;
        }
        let description = editor.description.read(cx).value();
        if description.trim().is_empty() || self.live_settings.system.diagnostics.pending.is_some()
        {
            return None;
        }
        if description.encode_utf16().count() > 10_000 {
            self.notice(
                self.theme.tr(
                    "Use at most 10,000 characters.",
                    "描述最多可输入 10,000 个字符。",
                ),
                cx,
            );
            return None;
        }
        let extras = editor.extras;
        #[cfg(windows)]
        if !editor.screenshot.ready_to_prepare() {
            return None;
        }
        let mut payload = json!({
            "description": description.as_ref(),
            "range": editor.range,
            "verbose": extras.verbose,
            "titles": extras.titles,
            "messages": extras.messages,
        });
        #[cfg(windows)]
        if let Some(seen) = editor.screenshot.confirmed() {
            payload["screenshot"] = json!(seen.as_ref());
        }
        Some(payload)
    }

    pub(crate) fn prepare_report(
        &mut self,
        save: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(payload) = self.build_prepare_payload(cx) else {
            return;
        };
        if let Some(editor) = &mut self.live_settings.system.diagnostics.editor {
            editor.save_when_ready = save;
            editor.submit_when_ready = false;
        }
        self.request_diagnostics("prepare", payload, cx);
    }

    #[allow(dead_code)]
    pub(crate) fn submit_draft_report(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(payload) = self.build_prepare_payload(cx) else {
            return;
        };
        if let Some(editor) = &mut self.live_settings.system.diagnostics.editor {
            editor.save_when_ready = false;
            editor.submit_when_ready = true;
        }
        self.request_diagnostics("prepare", payload, cx);
    }

    pub(crate) fn submit_report(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.live_settings.system.diagnostics.editor else {
            return;
        };
        let Some(report) = editor.report.as_ref().filter(|r| !r.local_only) else {
            return;
        };
        if editor.submitted.is_some()
            || !self.live_account_signed_in()
            || !self.settings.use_kettu_cloud
            || self.live_settings.system.diagnostics.pending.is_some()
            || self.is_remote_workspace()
        {
            return;
        }
        let mut payload = json!({ "id": report.id });
        if let Some(approval) = report
            .approval
            .as_deref()
            .or_else(|| editor.preview.as_ref().and_then(|p| p.approval.as_deref()))
        {
            payload["approval"] = json!(approval);
        }
        self.request_diagnostics("submit", payload, cx);
    }

    pub(crate) fn watch_recording_clock(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.system.diagnostics;
        let Some(status) = state.status.as_ref() else {
            return;
        };
        let interval = if status.recording_until != 0 {
            1
        } else if status.verbose_until != 0 {
            60
        } else {
            return;
        };
        if state.clock.is_none() {
            state.clock = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(interval))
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

    pub(crate) fn select_report_file(
        &mut self,
        index: usize,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_settings.system.diagnostics;
        if state.pending.is_some() {
            return;
        }
        let Some(editor) = &mut state.editor else {
            return;
        };
        let Some(report) = &editor.report else {
            return;
        };
        let Some(file) = report.files.get(index) else {
            return;
        };
        let payload = json!({"id":report.id,"file":file.path,"offset":offset});
        editor.selected = index;
        editor.offset = offset;
        editor.preview = None;
        #[cfg(windows)]
        if file.path == "screenshot.png" && report.local_only {
            // The exact image was retained for local review. Never request
            // binary data from the text preview service.
            cx.notify();
            return;
        }
        self.request_diagnostics("preview", payload, cx);
    }

    fn save_report_file(&mut self, zip: String, cx: &mut Context<Self>) {
        let t = self.theme;
        let failed = t.tr(
            "Could not save the report. Choose a new .zip file.",
            "无法保存报告，请选择一个新的 .zip 文件。",
        );
        let Some(home) = std::env::home_dir() else {
            self.notice(failed, cx);
            return;
        };
        let dialog = cx.prompt_for_new_path(&home, Some("oinas-report.zip"));
        cx.spawn(async move |this, cx| {
            let saved = match dialog.await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(mut path))) => {
                    if path.extension().is_none() {
                        path.set_extension("zip");
                    }
                    cx.background_executor()
                        .spawn(async move { save_report_zip(&path, &zip).is_ok() })
                        .await
                }
                _ => false,
            };
            let _ = this.update(cx, |this, cx| {
                this.notice(
                    if saved {
                        t.tr("Report saved", "报告已保存")
                    } else {
                        failed
                    },
                    cx,
                );
            });
        })
        .detach();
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
        if state
            .status
            .as_ref()
            .is_some_and(|s| s.recording_until != 0)
        {
            self.notice(
                t.tr("Stop recording before restarting.", "重启前请先停止录制。"),
                cx,
            );
            return;
        }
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
        if status.recording_until != 0 {
            self.notice(
                self.theme
                    .tr("Stop recording before restarting.", "重启前请先停止录制。"),
                cx,
            );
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let cloud_signed_in = self.settings.use_kettu_cloud
            && self.live_account_signed_in()
            && !self.is_remote_workspace();
        let state = &mut self.live_settings.system.diagnostics;
        let Some((_, command)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        let data = result.as_ref().ok();
        if std::mem::take(&mut state.detached) {
            let drop_id = state
                .drop_after_reply
                .take()
                .or_else(|| data.and_then(|v| v["id"].as_u64()));
            if let Some(id) = drop_id {
                self.request_diagnostics("drop", json!({"id":id}), cx);
            }
            cx.notify();
            return true;
        }
        let mut preview = false;
        let mut save_id = None;
        let mut submit_payload: Option<Value> = None;
        let mut failure = None;
        let mut archive = None;
        state.failed = match command {
            "prepare" => {
                if let Some(editor) = &mut state.editor {
                    editor.report = data
                        .and_then(|value| serde_json::from_value::<Report>(value.clone()).ok())
                        .filter(|report| {
                            report.size <= MAX_ZIP
                                && !report.files.is_empty()
                                && report.files.len() <= 32
                        });
                    preview = editor.report.is_some();
                    if preview {
                        // The draft, including its focused action, leaves the tree.
                        // Keep keyboard events in the still-mounted dialog.
                        editor.focus.focus(window, cx);
                    }
                    let save_now = std::mem::take(&mut editor.save_when_ready);
                    let submit_now = std::mem::take(&mut editor.submit_when_ready);
                    if save_now {
                        save_id = editor.report.as_ref().map(|r| r.id);
                    } else if submit_now && let Some(report) = editor.report.as_ref() {
                        if !report.local_only && report.can_submit && cloud_signed_in {
                            let mut payload = json!({ "id": report.id });
                            if let Some(approval) = report.approval.as_deref() {
                                payload["approval"] = json!(approval);
                            }
                            submit_payload = Some(payload);
                        } else {
                            save_id = Some(report.id);
                        }
                    }
                    !preview
                } else {
                    false
                }
            }
            "preview" => {
                if let Some(editor) = &mut state.editor {
                    editor.preview =
                        data.and_then(|value| serde_json::from_value(value.clone()).ok());
                    editor.preview.is_none()
                } else {
                    false
                }
            }
            "submit" => {
                if let Some(editor) = &mut state.editor {
                    if let Some(report) = &mut editor.report {
                        report.approval = None;
                    }
                    if let Some(view) = &mut editor.preview {
                        view.approval = None;
                    }
                    editor.submitted = data
                        .and_then(|v| v["submitted"].as_str())
                        .filter(|s| valid_report_id(s))
                        .map(str::to_owned);
                    if editor.submitted.is_some() {
                        editor.focus.focus(window, cx);
                    } else {
                        let t = self.theme;
                        failure = Some(match data.and_then(|v| v["failed"].as_str()) {
                            Some("too_large") => t.tr(
                                "The report is too large. Choose a shorter range or fewer extras.",
                                "报告太大，请缩短时间范围或减少附件。",
                            ),
                            Some("rate_limited") => t.tr(
                                "Too many reports were submitted today. Try again tomorrow.",
                                "今天提交的报告太多了，请明天再试。",
                            ),
                            Some("network") => t.tr(
                                "Could not reach Kettu. Check your connection and try again.",
                                "无法连接 Kettu，请检查网络后重试。",
                            ),
                            Some("signed_out" | "unauthorized") => {
                                t.tr("Sign in again before submitting.", "请重新登录后再提交。")
                            }
                            _ => t.tr(
                                "The report could not be submitted. You can save it locally.",
                                "无法提交报告，可以改为保存到本地。",
                            ),
                        });
                    }
                }
                false
            }
            "archive" => {
                if state.editor.is_some() {
                    archive = data
                        .and_then(|value| value["zip"].as_str())
                        .map(str::to_owned);
                    archive.is_none()
                } else {
                    false
                }
            }
            _ => {
                if let Some(status) = data
                    .and_then(|value| serde_json::from_value::<Status>(value.clone()).ok())
                    .filter(|s| {
                        !s.failed
                            && s.folder
                                .as_ref()
                                .is_some_and(|path| path.is_absolute() && path.ends_with("logs"))
                    })
                {
                    state.status = Some(status);
                    state.clock = None;
                    false
                } else {
                    true
                }
            }
        };
        if state.failed {
            self.notice(
                self.theme.tr(
                    "Could not complete the diagnostics request.",
                    "诊断操作未能完成。",
                ),
                cx,
            );
        } else if let Some(message) = failure {
            self.notice(message, cx);
        } else if command == "prepareDebug" {
            self.restart_desktop(true, cx);
        } else if command == "stop" || std::mem::take(&mut state.auto_report) {
            self.show_problem_report(true, window, cx);
        } else if command == "delete" {
            self.notice(self.theme.setting("advanced.detailedRecords.deleted"), cx);
        } else if let Some(payload) = submit_payload {
            self.request_diagnostics("submit", payload, cx);
        } else if let Some(id) = save_id {
            self.request_diagnostics("archive", json!({"id":id}), cx);
        } else if preview {
            self.select_report_file(0, 0, cx);
        } else if let Some(zip) = archive {
            self.save_report_file(zip, cx);
            if self
                .live_settings
                .system
                .diagnostics
                .editor
                .as_ref()
                .is_some_and(|e| e.preview.is_none())
            {
                self.select_report_file(0, 0, cx);
            }
        }
        let state = &mut self.live_settings.system.diagnostics;
        if state.pending.is_none()
            && let Some(id) = state.drop_after_reply.take()
        {
            self.request_diagnostics("drop", json!({"id":id}), cx);
        } else if state.pending.is_none() && std::mem::take(&mut state.refresh) {
            self.request_diagnostics("status", json!({}), cx);
        }
        cx.notify();
        true
    }
}

pub(crate) fn valid_report_id(id: &str) -> bool {
    id.strip_prefix("KR-").is_some_and(|code| {
        code.len() == 6
            && code
                .bytes()
                .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validated_receipt_has_no_account_or_link_data() {
        assert!(valid_report_id("KR-7F3K2Q"));
        for id in [
            "KR-I23456",
            "KR-L23456",
            "KR-U23456",
            "KR-7F3K2Q?auth=x",
            "https://example.invalid",
        ] {
            assert!(!valid_report_id(id));
        }
        assert!(
            !Extras {
                verbose: true,
                ..Extras::default()
            }
            .private()
        );
        assert!(
            Extras {
                messages: true,
                ..Extras::default()
            }
            .private()
        );
        assert!(
            Extras {
                titles: true,
                ..Extras::default()
            }
            .private()
        );
    }
    #[test]
    fn save_checks_extension_signature_and_does_not_overwrite() {
        let path =
            std::env::temp_dir().join(format!("kettu-report-test-{}.zip", std::process::id()));
        assert!(save_report_zip(&path.with_extension("exe"), "UEsDBA==").is_err());
        assert!(save_report_zip(&path, "bm90YXppcA==").is_err());
        save_report_zip(&path, "UEsDBA==").unwrap();
        assert_eq!(
            save_report_zip(&path, "UEsDBA==").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"PK\x03\x04");
        std::fs::remove_file(path).unwrap();
    }
}
