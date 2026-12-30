//! Native GPUI desktop application update bridge.
//! All release checks, SHA-256 verification and installer launches stay on the local host;
//! GPUI only displays sanitized status and triggers reviewed commands by revision.
use crate::{
    Workbench,
    settings::{
        SectionId,
        controls::{PillTone, ghost_btn, primary_btn, secondary_btn, setting_row, status_pill},
    },
    ui::{Theme, col, row},
};
use gpui::{
    AppContext, Context, Div, Entity, FontWeight, MouseButton, Stateful, Window, div, prelude::*,
    px,
};
use gpui_component::{
    Disableable as _,
    checkbox::Checkbox,
    input::{Textarea, TextareaState},
};
use serde::Deserialize;
use serde_json::{Value, json};

const RELEASES_BASE: &str = "https://github.com/Ariember/Oinas/releases";
const BETA_VOTE_REASON_MAX: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Status,
    Check,
    Download,
    Cancel,
    Install,
    Reveal,
    Skip,
    Unskip,
    SyncPreferences,
    DismissUpdated,
    BetaStatus,
    BetaVote,
    BetaDismiss,
    BetaSnooze,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BusySummary {
    pub(crate) sessions: usize,
    pub(crate) waitable_sessions: usize,
    pub(crate) terminals: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BetaStatusSummary {
    pub(crate) version: String,
    pub(crate) active_minutes: u32,
    pub(crate) min_active_minutes: u32,
    pub(crate) gate_status: Option<String>,
    #[serde(default)]
    pub(crate) approves: u32,
    #[serde(default)]
    pub(crate) min_voters: u32,
    #[serde(default)]
    pub(crate) approval_rate: u32,
    #[serde(default)]
    pub(crate) gate_met: bool,
    #[serde(default)]
    pub(crate) approve_points: u32,
    #[serde(default)]
    pub(crate) block_points: u32,
    pub(crate) my_verdict: Option<String>,
    #[serde(default)]
    pub(crate) my_report_id: Option<String>,
    #[serde(default)]
    pub(crate) settlement_status: Option<String>,
    #[serde(default)]
    pub(crate) settled_points: Option<u32>,
    pub(crate) can_vote: bool,
    #[serde(default)]
    pub(crate) eligible: bool,
    pub(crate) show_prompt: bool,
    #[serde(default)]
    pub(crate) signed_in: bool,
    #[serde(default)]
    pub(crate) cloud_enabled: bool,
    #[serde(default)]
    pub(crate) has_backend: bool,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

fn default_source() -> String {
    "auto".to_owned()
}

fn default_automatic() -> String {
    "download".to_owned()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    action: String,
    revision: u64,
    pub(crate) current: String,
    #[serde(default)]
    pub(crate) updated_from: Option<String>,
    pub(crate) development: bool,
    pub(crate) channel: String,
    #[serde(default = "default_source")]
    pub(crate) source: String,
    #[serde(default = "default_source")]
    pub(crate) effective_source: String,
    #[serde(default)]
    pub(crate) resolved_source_id: Option<String>,
    #[serde(default)]
    pub(crate) has_mirrors: bool,
    #[serde(default = "default_automatic")]
    pub(crate) automatic: String,
    pub(crate) phase: String,
    pub(crate) mode: String,
    pub(crate) checked: bool,
    pub(crate) target: Option<String>,
    pub(crate) progress: Option<u8>,
    #[serde(default)]
    pub(crate) skipped_version: Option<String>,
    #[serde(default)]
    pub(crate) skipped: bool,
    #[serde(default)]
    pub(crate) auto_restart: Option<String>,
    #[serde(default)]
    pub(crate) busy_summary: Option<BusySummary>,
    #[serde(default)]
    pub(crate) beta_status: Option<BetaStatusSummary>,
    pub(crate) can_check: bool,
    pub(crate) can_download: bool,
    pub(crate) can_install: bool,
    pub(crate) can_cancel: bool,
    pub(crate) can_reveal: bool,
    #[serde(default)]
    pub(crate) can_skip: bool,
    #[serde(default)]
    pub(crate) can_unskip: bool,
    pub(crate) error_code: Option<String>,
    #[serde(default)]
    should_quit: bool,
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.contains("..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
}

fn valid_source_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn valid_report_tag(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn valid_beta_status(beta: &BetaStatusSummary) -> bool {
    valid_version(&beta.version)
        && beta.approval_rate <= 100
        && beta.gate_status.as_deref().is_none_or(|s| {
            matches!(
                s,
                "testing"
                    | "blocked"
                    | "abandoned"
                    | "rolling_out"
                    | "paused"
                    | "full"
                    | "rolled_back"
            )
        })
        && beta
            .my_verdict
            .as_deref()
            .is_none_or(|v| matches!(v, "approve" | "block"))
        && beta.my_report_id.as_deref().is_none_or(valid_report_tag)
        && beta
            .settlement_status
            .as_deref()
            .is_none_or(|s| matches!(s, "pending" | "settled"))
}

impl Snapshot {
    fn parse(data: &Value) -> Option<Self> {
        let snap: Self = serde_json::from_value(data.clone()).ok()?;
        (snap.action == "desktopUpdate"
            && snap.revision > 0
            && valid_version(&snap.current)
            && snap.updated_from.as_deref().is_none_or(valid_version)
            && matches!(snap.channel.as_str(), "stable" | "beta")
            && matches!(snap.source.as_str(), "auto" | "github")
            && matches!(snap.effective_source.as_str(), "auto" | "github")
            && snap
                .resolved_source_id
                .as_deref()
                .is_none_or(valid_source_id)
            && matches!(
                snap.automatic.as_str(),
                "download" | "restart" | "notify" | "off"
            )
            && matches!(
                snap.phase.as_str(),
                "idle" | "checking" | "available" | "downloading" | "ready" | "error"
            )
            && matches!(snap.mode.as_str(), "install" | "link")
            && snap.target.as_deref().is_none_or(valid_version)
            && snap.skipped_version.as_deref().is_none_or(valid_version)
            && snap
                .auto_restart
                .as_deref()
                .is_none_or(|s| matches!(s, "scheduled" | "waiting_idle" | "triggered"))
            && snap.beta_status.as_ref().is_none_or(valid_beta_status)
            && snap.progress.is_none_or(|p| p <= 100)
            && snap
                .error_code
                .as_deref()
                .is_none_or(|c| matches!(c, "network" | "checksum" | "install")))
        .then_some(snap)
    }

    pub(crate) fn is_checking(&self) -> bool {
        self.phase == "checking"
    }

    pub(crate) fn is_available(&self) -> bool {
        matches!(self.phase.as_str(), "available" | "ready") && !self.skipped
    }

    pub(crate) fn needs_attention(&self) -> bool {
        self.phase == "error"
    }

    fn notes_range(&self) -> (Option<&str>, &str) {
        match self.target.as_deref() {
            Some(target) => (Some(&self.current), target),
            None => (self.updated_from.as_deref(), &self.current),
        }
    }
}

fn source_display_name(
    t: Theme,
    resolved_source_id: Option<&str>,
    effective_source: &str,
    has_mirrors: bool,
) -> String {
    match resolved_source_id {
        Some("github") => "GitHub · Ariember/Oinas".to_owned(),
        Some(id) => {
            if t.zh {
                format!("镜像源 {id} · Ariember/Oinas")
            } else {
                format!("Mirror ({id}) · Ariember/Oinas")
            }
        }
        None if effective_source == "auto" && has_mirrors => t
            .tr(
                "Ariember/Oinas mirrors → GitHub",
                "Ariember/Oinas 镜像源（失败回退 GitHub）",
            )
            .to_owned(),
        None => "GitHub · Ariember/Oinas".to_owned(),
    }
}

pub(crate) fn release_page_url(target: Option<&str>) -> String {
    match target.map(|v| v.trim_start_matches(['v', 'V'])) {
        Some(v) if valid_version(v) && v != "0.0.0" => format!("{RELEASES_BASE}/tag/v{v}"),
        _ => RELEASES_BASE.to_owned(),
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<(u32, Command)>,
    dirty: bool,
    sync_prefs: bool,
    failed: bool,
    beta_drawer_open: bool,
    beta_reason: Option<Entity<TextareaState>>,
    beta_skip_report: bool,
    beta_submit_error: Option<String>,
}

impl State {
    pub(crate) fn checking(&self) -> bool {
        self.pending
            .is_some_and(|(_, cmd)| matches!(cmd, Command::Check))
            || self.snapshot.as_ref().is_some_and(Snapshot::is_checking)
    }

    pub(crate) fn available(&self) -> bool {
        self.snapshot.as_ref().is_some_and(Snapshot::is_available)
    }

    pub(crate) fn attention(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(Snapshot::needs_attention)
    }

    pub(crate) fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn mark_preferences_changed(&mut self) {
        self.invalidate();
        self.sync_prefs = true;
    }

    #[cfg(test)]
    pub(crate) fn needs_preference_sync(&self) -> bool {
        self.sync_prefs
    }
}

impl Workbench {
    fn can_use_desktop_updates(&self) -> bool {
        self.live.is_some() && !self.is_remote_workspace() && self.services_ready()
    }

    fn send_desktop_update(&mut self, command: Command, payload: Value, cx: &mut Context<Self>) {
        if !self.can_use_desktop_updates() {
            return;
        }
        let state = &mut self.live_settings.system.desktop_update;
        if state.pending.is_some() && command != Command::Cancel {
            return;
        }
        let token = self.send_service("settings", self.active, payload, cx);
        let state = &mut self.live_settings.system.desktop_update;
        state.failed = token.is_none();
        state.pending = token.map(|id| (id, command));
        if token.is_some() && matches!(command, Command::Status | Command::SyncPreferences) {
            state.dirty = false;
        }
        if token.is_some() && command == Command::SyncPreferences {
            state.sync_prefs = false;
        }
        cx.notify();
    }

    pub(crate) fn ensure_desktop_update(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_desktop_updates() {
            return;
        }
        let state = &self.live_settings.system.desktop_update;
        if state.pending.is_some() {
            return;
        }
        if state.sync_prefs {
            self.send_desktop_update(
                Command::SyncPreferences,
                json!({"action": "desktopUpdate", "command": "syncPreferences"}),
                cx,
            );
            return;
        }
        if state.snapshot.is_some() && !state.dirty {
            return;
        }
        if state.failed && !state.dirty {
            return;
        }
        self.send_desktop_update(
            Command::Status,
            json!({"action": "desktopUpdate", "command": "status"}),
            cx,
        );
    }

    pub(crate) fn sync_desktop_update_preferences(&mut self, cx: &mut Context<Self>) {
        self.live_settings
            .system
            .desktop_update
            .mark_preferences_changed();
        self.ensure_desktop_update(cx);
    }

    pub(crate) fn skip_desktop_update(&mut self, cx: &mut Context<Self>) {
        let Some((revision, target)) = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .filter(|s| s.can_skip)
            .and_then(|s| s.target.clone().map(|t| (s.revision, t)))
        else {
            return;
        };
        self.send_desktop_update(
            Command::Skip,
            json!({
                "action": "desktopUpdate",
                "command": "skip",
                "revision": revision,
                "version": target,
            }),
            cx,
        );
    }

    pub(crate) fn unskip_desktop_update(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .filter(|s| s.can_unskip)
            .map(|s| s.revision)
        else {
            return;
        };
        self.send_desktop_update(
            Command::Unskip,
            json!({
                "action": "desktopUpdate",
                "command": "unskip",
                "revision": revision,
            }),
            cx,
        );
    }

    pub(crate) fn dismiss_desktop_updated(&mut self, cx: &mut Context<Self>) {
        self.send_desktop_update(
            Command::DismissUpdated,
            json!({"action": "desktopUpdate", "command": "dismissUpdated"}),
            cx,
        );
    }

    pub(crate) fn refresh_beta_verification(&mut self, cx: &mut Context<Self>) {
        self.send_desktop_update(
            Command::BetaStatus,
            json!({"action": "desktopUpdate", "command": "betaStatus", "revalidate": true}),
            cx,
        );
    }

    pub(crate) fn approve_beta_verification(&mut self, cx: &mut Context<Self>) {
        self.live_settings.system.desktop_update.beta_submit_error = None;
        self.send_desktop_update(
            Command::BetaVote,
            json!({"action": "desktopUpdate", "command": "betaVote", "verdict": "approve"}),
            cx,
        );
    }

    pub(crate) fn toggle_beta_block_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = self
            .theme
            .tr(
                "Describe the issue you ran into on this Beta build…",
                "请简要描述你在该 Beta 版本中遇到的问题…",
            )
            .to_owned();
        let state = &mut self.live_settings.system.desktop_update;
        state.beta_drawer_open = !state.beta_drawer_open;
        state.beta_submit_error = None;
        if state.beta_drawer_open {
            let input = state
                .beta_reason
                .get_or_insert_with(|| {
                    cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder))
                })
                .clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn set_beta_attach_report(&mut self, attach: bool, cx: &mut Context<Self>) {
        self.live_settings.system.desktop_update.beta_skip_report = !attach;
        cx.notify();
    }

    pub(crate) fn submit_beta_block_vote(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.live_settings.system.desktop_update.beta_reason.clone() else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let raw = input.read(cx).value().to_string();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.live_settings.system.desktop_update.beta_submit_error = Some(
                self.theme
                    .tr(
                        "Please describe the issue before submitting.",
                        "提交前请先描述遇到的问题。",
                    )
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        if trimmed.chars().count() > BETA_VOTE_REASON_MAX {
            self.live_settings.system.desktop_update.beta_submit_error = Some(
                self.theme
                    .tr(
                        "Issue description is too long (max 2000 characters).",
                        "问题描述过长（最多 2000 字符）。",
                    )
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let attach_report = !self.live_settings.system.desktop_update.beta_skip_report;
        self.live_settings.system.desktop_update.beta_submit_error = None;
        self.send_desktop_update(
            Command::BetaVote,
            json!({
                "action": "desktopUpdate",
                "command": "betaVote",
                "verdict": "block",
                "reason": trimmed,
                "attachReport": attach_report,
            }),
            cx,
        );
    }

    pub(crate) fn snooze_beta_verification(&mut self, cx: &mut Context<Self>) {
        self.send_desktop_update(
            Command::BetaSnooze,
            json!({"action": "desktopUpdate", "command": "betaSnooze"}),
            cx,
        );
    }

    pub(crate) fn dismiss_beta_verification(&mut self, cx: &mut Context<Self>) {
        self.send_desktop_update(
            Command::BetaDismiss,
            json!({"action": "desktopUpdate", "command": "betaDismiss"}),
            cx,
        );
    }

    pub(crate) fn check_desktop_update(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_desktop_updates() {
            return;
        }
        if self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.can_check)
        {
            return;
        }
        self.send_desktop_update(
            Command::Check,
            json!({"action": "desktopUpdate", "command": "check"}),
            cx,
        );
    }

    pub(crate) fn download_desktop_update(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .filter(|s| s.can_download)
            .map(|s| s.revision)
        else {
            return;
        };
        self.send_desktop_update(
            Command::Download,
            json!({"action": "desktopUpdate", "command": "download", "revision": revision, "confirmed": true}),
            cx,
        );
    }

    pub(crate) fn cancel_desktop_update(&mut self, cx: &mut Context<Self>) {
        self.send_desktop_update(
            Command::Cancel,
            json!({"action": "desktopUpdate", "command": "cancel"}),
            cx,
        );
    }

    pub(crate) fn install_desktop_update(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .filter(|s| s.can_install)
            .map(|s| s.revision)
        else {
            return;
        };
        self.send_desktop_update(
            Command::Install,
            json!({"action": "desktopUpdate", "command": "install", "revision": revision, "confirmed": true}),
            cx,
        );
    }

    pub(crate) fn reveal_desktop_update(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .filter(|s| s.can_reveal)
            .map(|s| s.revision)
        else {
            return;
        };
        self.send_desktop_update(
            Command::Reveal,
            json!({"action": "desktopUpdate", "command": "reveal", "revision": revision}),
            cx,
        );
    }

    pub(crate) fn sidebar_update_version(&self) -> String {
        self.live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .map_or(env!("KETTU_APP_VERSION"), |snap| snap.notes_range().1)
            .to_owned()
    }

    pub(crate) fn open_sidebar_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .filter(|_| self.can_use_desktop_updates())
        else {
            self.open_desktop_update_release(cx);
            return;
        };
        let (from, to) = snapshot.notes_range();
        let (from, to) = (from.map(str::to_owned), to.to_owned());
        self.leave_settings_host(window, cx);
        self.settings.open_section(SectionId::Updates);
        self.navigate(crate::Page::Settings, window, cx);
        self.open_release_notes_range(from, to, window, cx);
    }

    pub(crate) fn open_desktop_update_release(&mut self, cx: &mut Context<Self>) {
        let target = self
            .live_settings
            .system
            .desktop_update
            .snapshot
            .as_ref()
            .and_then(|s| s.target.as_deref());
        let url = release_page_url(target);
        #[cfg(feature = "visual-tests")]
        if let Some(intercepted) = &mut self.links.intercepted {
            intercepted.push(url);
            return;
        }
        cx.open_url(&url);
    }

    pub(crate) fn receive_desktop_update(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            if result.as_ref().is_ok_and(|v| v["event"] == "desktopUpdate") {
                self.live_settings.system.desktop_update.dirty = true;
                self.ensure_desktop_update(cx);
                return true;
            }
            return false;
        }
        let state = &mut self.live_settings.system.desktop_update;
        let Some((_, command)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        let mut quit_for_installer = false;
        let is_beta_command = matches!(
            command,
            Command::BetaStatus | Command::BetaVote | Command::BetaDismiss | Command::BetaSnooze
        );
        if is_beta_command {
            if result.is_ok() {
                state.dirty = true;
                state.failed = false;
                if command == Command::BetaVote {
                    state.beta_drawer_open = false;
                    state.beta_submit_error = None;
                    state.beta_reason = None;
                    self.notice(
                        self.theme.tr(
                            "Beta verification feedback recorded.",
                            "已提交 Beta 验收反馈。",
                        ),
                        cx,
                    );
                }
            } else if command == Command::BetaVote {
                state.beta_submit_error = Some(
                    self.theme
                        .tr(
                            "Could not submit the beta verification vote. Voting may have closed.",
                            "无法提交 Beta 验收投票，该版本验收可能已结束。",
                        )
                        .to_owned(),
                );
                state.dirty = true;
            }
        } else {
            match result.as_ref().ok().and_then(Snapshot::parse) {
                Some(snap) => {
                    quit_for_installer = matches!(
                        command,
                        Command::Install
                            | Command::Status
                            | Command::SyncPreferences
                            | Command::Unskip
                    ) && snap.should_quit;
                    state.snapshot = Some(snap);
                    state.failed = false;
                }
                None => {
                    state.failed = true;
                    match command {
                        Command::Install => self.notice(
                            self.theme.tr(
                                "Could not launch the update installer.",
                                "无法启动更新安装程序。",
                            ),
                            cx,
                        ),
                        Command::Skip => self.notice(
                            self.theme
                                .tr("Could not skip this version.", "无法跳过此版本。"),
                            cx,
                        ),
                        Command::Unskip => self.notice(
                            self.theme.tr(
                                "Could not restore the skipped version.",
                                "无法取消跳过该版本。",
                            ),
                            cx,
                        ),
                        _ => {}
                    }
                }
            }
        }
        let needs_refresh = self.live_settings.system.desktop_update.dirty
            || self.live_settings.system.desktop_update.sync_prefs;
        cx.notify();
        if quit_for_installer {
            cx.quit();
            return true;
        }
        if needs_refresh {
            self.ensure_desktop_update(cx);
        }
        true
    }

    pub(crate) fn desktop_update_about_label(&self) -> Option<String> {
        let t = self.theme;
        let snap = self.live_settings.system.desktop_update.snapshot.as_ref()?;
        if snap.skipped && matches!(snap.phase.as_str(), "available" | "ready") {
            let ver = snap.target.as_deref().unwrap_or("");
            return Some(if t.zh {
                format!("已跳过 v{ver}")
            } else {
                format!("v{ver} skipped")
            });
        }
        match snap.phase.as_str() {
            "checking" => Some(t.setting("about.updates.checking").to_owned()),
            "downloading" => {
                let ver = snap.target.as_deref().unwrap_or("");
                let base = t
                    .setting("about.updates.downloading")
                    .replace("{{version}}", ver);
                match snap.progress {
                    Some(pct) => Some(format!("{base} · {pct}%")),
                    None => Some(base),
                }
            }
            "ready" => {
                let ver = snap.target.as_deref().unwrap_or("");
                match snap.auto_restart.as_deref() {
                    Some("waiting_idle") => Some(if t.zh {
                        format!("v{ver} 等待空闲后自动重启")
                    } else {
                        format!("v{ver} · waiting to restart")
                    }),
                    Some("scheduled") => Some(if t.zh {
                        format!("v{ver} 即将自动重启安装")
                    } else {
                        format!("v{ver} · restarting soon")
                    }),
                    _ => Some(t.setting("about.updates.ready").replace("{{version}}", ver)),
                }
            }
            "available" => {
                let ver = snap.target.as_deref().unwrap_or("");
                Some(
                    t.setting("about.updates.available")
                        .replace("{{version}}", ver),
                )
            }
            "error" => Some(t.setting("about.updates.failed").to_owned()),
            _ if snap.checked => Some(t.setting("about.updates.upToDate").to_owned()),
            _ if snap.development => Some(t.setting("about.updates.offDevelopment").to_owned()),
            _ => Some(t.setting("about.updates.notChecked").to_owned()),
        }
    }

    pub(crate) fn render_desktop_update_overview(
        &self,
        row_state: crate::settings::controls::RowState,
        whats_new: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let state = &self.live_settings.system.desktop_update;
        let Some(snap) = state.snapshot.as_ref() else {
            let label = if state.checking() {
                t.setting("about.updates.checking")
            } else {
                t.setting("about.updates.notChecked")
            };
            return setting_row(
                t,
                "updates-overview",
                row_state,
                true,
                label,
                None,
                whats_new,
            );
        };

        let source_name = source_display_name(
            t,
            snap.resolved_source_id.as_deref(),
            &snap.effective_source,
            snap.has_mirrors,
        );
        let (title, detail): (String, Option<String>) = if snap.skipped
            && matches!(snap.phase.as_str(), "available" | "ready")
        {
            let ver = snap.target.as_deref().unwrap_or("");
            let title = if t.zh {
                format!("已跳过版本 v{ver}")
            } else {
                format!("Skipped v{ver}")
            };
            let detail = t
                    .tr(
                        "Automatic downloads, auto-restart, and reminders are paused for this version until a newer release arrives.",
                        "已暂停该版本的自动下载、自动重启和更新提醒，直到更晚的新版本发布。",
                    )
                    .to_owned();
            (title, Some(detail))
        } else {
            match snap.phase.as_str() {
                "checking" => (
                    t.setting("about.updates.checking").to_owned(),
                    Some(if t.zh {
                        format!("正在检查 {source_name} 的最新发行版…")
                    } else {
                        format!("Checking {source_name} for updates…")
                    }),
                ),
                "available" => {
                    let ver = snap.target.as_deref().unwrap_or("");
                    let title = t
                        .setting("about.updates.available")
                        .replace("{{version}}", ver);
                    let detail = if snap.development {
                        t.tr(
                                "Development build · Open Ariember/Oinas releases to download the installer.",
                                "当前为开发版本 · 可前往 Ariember/Oinas 发布页下载安装包。",
                            )
                            .to_owned()
                    } else if snap.mode == "install" {
                        if t.zh {
                            format!(
                                "来源：{source_name} · 下载后将对照 sha256sums.txt 进行 SHA-256 校验。"
                            )
                        } else {
                            format!(
                                "Source: {source_name} · Verified against sha256sums.txt before installing."
                            )
                        }
                    } else {
                        t.tr(
                            "Open Ariember/Oinas releases on GitHub to download this version.",
                            "请前往 Ariember/Oinas 的 GitHub 发布页下载该版本。",
                        )
                        .to_owned()
                    };
                    (title, Some(detail))
                }
                "downloading" => {
                    let ver = snap.target.as_deref().unwrap_or("");
                    let title = t
                        .setting("about.updates.downloading")
                        .replace("{{version}}", ver);
                    let pct = snap.progress.unwrap_or(0);
                    let detail = if t.zh {
                        format!("正在从 {source_name} 下载并校验安装包 · {pct}%")
                    } else {
                        format!("Downloading and verifying installer from {source_name} · {pct}%")
                    };
                    (title, Some(detail))
                }
                "ready" => {
                    let ver = snap.target.as_deref().unwrap_or("");
                    let title = t.setting("about.updates.ready").replace("{{version}}", ver);
                    let detail = match snap.auto_restart.as_deref() {
                            Some("waiting_idle") => match snap.busy_summary.as_ref() {
                                Some(busy) if busy.sessions > 0 || busy.terminals > 0 => {
                                    if t.zh {
                                        format!(
                                            "SHA-256 校验通过。正在等待 {} 个活跃会话、{} 个终端空闲后自动重启安装。",
                                            busy.sessions, busy.terminals
                                        )
                                    } else {
                                        format!(
                                            "SHA-256 verified. Waiting for {} active session(s) and {} terminal(s) to finish before restarting automatically.",
                                            busy.sessions, busy.terminals
                                        )
                                    }
                                }
                                _ => t
                                    .tr(
                                        "SHA-256 verified. Waiting for active sessions and terminals to finish before restarting automatically.",
                                        "SHA-256 校验通过。正在等待当前会话和终端空闲后自动重启安装。",
                                    )
                                    .to_owned(),
                            },
                            Some("scheduled") => t
                                .tr(
                                    "SHA-256 verified. Restarting automatically to launch the installer…",
                                    "SHA-256 校验通过。即将自动重启并启动安装程序…",
                                )
                                .to_owned(),
                            Some("triggered") => t
                                .tr(
                                    "SHA-256 verified. Update installer launched.",
                                    "SHA-256 校验通过。已启动更新安装程序。",
                                )
                                .to_owned(),
                            _ if cfg!(target_os = "windows") => t
                                .tr(
                                    "SHA-256 verified. Launching the setup wizard will close Oinas so files can be updated.",
                                    "SHA-256 校验通过。启动安装程序时将关闭 Oinas 以完成覆盖更新。",
                                )
                                .to_owned(),
                            _ if cfg!(target_os = "macos") => {
                                t.setting("about.updates.downloadDetail").to_owned()
                            }
                            _ => t
                                .tr(
                                    "SHA-256 verified. Reveal the .deb package to install it.",
                                    "SHA-256 校验通过。可在文件夹中查看 .deb 安装包进行安装。",
                                )
                                .to_owned(),
                        };
                    (title, Some(detail))
                }
                "error" => {
                    let title = t.setting("about.updates.failed").to_owned();
                    let detail = match snap.error_code.as_deref() {
                            Some("checksum") => t
                                .tr(
                                    "SHA-256 checksum verification failed; the downloaded file was discarded.",
                                    "SHA-256 校验失败，已丢弃下载的安装包。",
                                )
                                .to_owned(),
                            Some("install") => t
                                .tr(
                                    "Could not launch the downloaded installer. You can reveal it or open GitHub Releases.",
                                    "无法启动已下载的安装程序，可在文件夹中查看或前往 GitHub 发布页下载。",
                                )
                                .to_owned(),
                            _ => {
                                if snap.effective_source == "auto" && snap.has_mirrors {
                                    t.tr(
                                        "Could not reach configured Ariember/Oinas release sources or GitHub. Check your network or proxy settings.",
                                        "无法连接到已配置的 Ariember/Oinas 更新源或 GitHub，请检查网络或代理设置。",
                                    )
                                    .to_owned()
                                } else {
                                    t.tr(
                                        "Could not reach Ariember/Oinas on GitHub. Check your network or proxy settings.",
                                        "无法连接到 GitHub 上的 Ariember/Oinas，请检查网络或代理设置。",
                                    )
                                    .to_owned()
                                }
                            }
                        };
                    (title, Some(detail))
                }
                _ => {
                    let updated_prefix = snap.updated_from.as_deref().map(|from| {
                        if t.zh {
                            format!("已从 v{from} 更新至 v{} · ", snap.current)
                        } else {
                            format!("Updated from v{from} to v{} · ", snap.current)
                        }
                    });
                    let skipped_suffix = snap.skipped_version.as_deref().map(|v| {
                        if t.zh {
                            format!(" · 已跳过 v{v}")
                        } else {
                            format!(" · Skipped v{v}")
                        }
                    });
                    if snap.checked {
                        let mut info = if t.zh {
                            format!("当前版本 v{} · 来源 {source_name}", snap.current)
                        } else {
                            format!("Version v{} · Source: {source_name}", snap.current)
                        };
                        if let Some(prefix) = updated_prefix {
                            info = format!("{prefix}{info}");
                        }
                        if let Some(suffix) = skipped_suffix {
                            info.push_str(&suffix);
                        }
                        (t.setting("about.updates.upToDate").to_owned(), Some(info))
                    } else if snap.development {
                        let mut info = t
                            .tr(
                                "You can still check Ariember/Oinas releases manually.",
                                "你仍可手动检查 Ariember/Oinas 的最新发行版。",
                            )
                            .to_owned();
                        if let Some(suffix) = skipped_suffix {
                            info.push_str(&suffix);
                        }
                        (
                            t.setting("about.updates.offDevelopment").to_owned(),
                            Some(info),
                        )
                    } else {
                        let mut info = if t.zh {
                            format!("当前版本 v{} · 来源 {source_name}", snap.current)
                        } else {
                            format!("Version v{} · Source: {source_name}", snap.current)
                        };
                        if let Some(prefix) = updated_prefix {
                            info = format!("{prefix}{info}");
                        }
                        if let Some(suffix) = skipped_suffix {
                            info.push_str(&suffix);
                        }
                        (t.setting("about.updates.notChecked").to_owned(), Some(info))
                    }
                }
            }
        };

        let mut actions = row().flex_wrap().gap(px(8.));
        if snap.skipped && matches!(snap.phase.as_str(), "available" | "ready") {
            if snap.can_unskip {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-unskip",
                    t.tr("Stop skipping", "取消跳过"),
                    None,
                    cx,
                    |this, _, cx| this.unskip_desktop_update(cx),
                ));
            }
            if snap.can_install {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-anyway",
                    t.tr("Update anyway", "仍要更新"),
                    None,
                    cx,
                    |this, _, cx| this.install_desktop_update(cx),
                ));
            } else if snap.can_download {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-anyway",
                    t.tr("Update anyway", "仍要更新"),
                    None,
                    cx,
                    |this, _, cx| this.download_desktop_update(cx),
                ));
            } else if snap.mode == "link" {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-anyway",
                    t.tr("Update anyway", "仍要更新"),
                    None,
                    cx,
                    |this, _, cx| this.open_desktop_update_release(cx),
                ));
            }
        } else {
            if snap.can_install {
                let install_label = if cfg!(target_os = "windows") {
                    t.setting("about.updates.restart")
                } else if cfg!(target_os = "macos") {
                    t.tr("Open installer", "打开安装镜像")
                } else {
                    t.tr("Show installer", "查看安装包")
                };
                actions = actions.child(primary_btn(
                    t,
                    "desktop-update-install",
                    install_label,
                    None,
                    cx,
                    |this, _, cx| this.install_desktop_update(cx),
                ));
                if snap.can_cancel {
                    actions = actions.child(secondary_btn(
                        t,
                        "desktop-update-cancel",
                        t.tr("Cancel auto-restart", "取消自动重启"),
                        None,
                        cx,
                        |this, _, cx| this.cancel_desktop_update(cx),
                    ));
                }
                if snap.can_reveal && !cfg!(target_os = "linux") {
                    actions = actions.child(secondary_btn(
                        t,
                        "desktop-update-reveal",
                        t.tr("Show file", "打开位置"),
                        None,
                        cx,
                        |this, _, cx| this.reveal_desktop_update(cx),
                    ));
                }
            } else if snap.can_download {
                actions = actions.child(primary_btn(
                    t,
                    "desktop-update-download",
                    t.setting("about.updates.download"),
                    None,
                    cx,
                    |this, _, cx| this.download_desktop_update(cx),
                ));
            } else if snap.can_cancel {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-cancel",
                    t.tr("Cancel", "取消"),
                    None,
                    cx,
                    |this, _, cx| this.cancel_desktop_update(cx),
                ));
            } else if snap.phase == "available" && snap.mode == "link" {
                actions = actions.child(primary_btn(
                    t,
                    "desktop-update-open-release",
                    t.tr("Open release", "前往发布页"),
                    None,
                    cx,
                    |this, _, cx| this.open_desktop_update_release(cx),
                ));
            } else if snap.phase == "error" && snap.can_check {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-retry",
                    t.setting("about.updates.tryAgain"),
                    None,
                    cx,
                    |this, _, cx| this.check_desktop_update(cx),
                ));
            }
            if snap.can_skip {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-skip",
                    t.tr("Skip this version", "跳过此版本"),
                    None,
                    cx,
                    |this, _, cx| this.skip_desktop_update(cx),
                ));
            } else if snap.can_unskip {
                actions = actions.child(secondary_btn(
                    t,
                    "desktop-update-unskip",
                    t.tr("Stop skipping", "取消跳过"),
                    None,
                    cx,
                    |this, _, cx| this.unskip_desktop_update(cx),
                ));
            }
        }
        if snap.phase == "idle"
            && let Some(from) = snap.updated_from.clone()
        {
            let current = snap.current.clone();
            actions = actions
                .child(secondary_btn(
                    t,
                    "desktop-update-view-changes",
                    t.tr("View changes", "查看更新内容"),
                    None,
                    cx,
                    move |this, window, cx| {
                        this.open_release_notes_range(
                            Some(from.clone()),
                            current.clone(),
                            window,
                            cx,
                        );
                    },
                ))
                .child(secondary_btn(
                    t,
                    "desktop-update-dismiss-updated",
                    t.tr("Dismiss", "知道了"),
                    None,
                    cx,
                    |this, _, cx| this.dismiss_desktop_updated(cx),
                ));
        } else if matches!(snap.phase.as_str(), "available" | "ready")
            && !snap.development
            && let Some(target) = snap.target.clone()
        {
            let current = snap.current.clone();
            actions = actions.child(secondary_btn(
                t,
                "desktop-update-view-changes",
                t.tr("View changes", "查看更新内容"),
                None,
                cx,
                move |this, window, cx| {
                    this.open_release_notes_range(
                        Some(current.clone()),
                        target.clone(),
                        window,
                        cx,
                    );
                },
            ));
        }
        actions = actions.child(whats_new);
        if state.pending.is_some() {
            actions = actions.opacity(0.75);
        }

        let overview_row = setting_row(
            t,
            "updates-overview",
            row_state,
            true,
            &title,
            detail.as_deref(),
            div().child(actions),
        );
        let Some(beta_well) = render_beta_verification_well(t, snap, state, row_state.narrow, cx)
        else {
            return overview_row;
        };
        col()
            .id("updates-overview-with-beta")
            .child(overview_row)
            .child(beta_well)
    }
}

fn render_beta_verification_well(
    t: Theme,
    snap: &Snapshot,
    state: &State,
    narrow: bool,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if snap.development {
        return None;
    }
    let beta = snap.beta_status.as_ref()?;
    if !beta.cloud_enabled || !beta.has_backend {
        return None;
    }
    let busy = state.pending.is_some();

    let well_shell = |inner: Div| {
        col()
            .mx(px(16.))
            .mb(px(14.))
            .p(px(12.))
            .gap(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"))
            .child(inner)
    };

    // Signed-out Beta channel user -> gentle sign-in prompt (matching upstream BetaVerificationWell).
    if !beta.signed_in {
        if snap.channel != "beta" {
            return None;
        }
        let header = if narrow {
            col().gap(px(10.))
        } else {
            row().justify_between().items_center().gap(px(12.))
        };
        return Some(well_shell(
            header
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr(
                                    "Sign in to participate in Beta verification",
                                    "登录账号即可参与 Beta 验收表决",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Beta verification status and voting require a signed-in account.",
                                    "查询 Beta 验收门控状态与提交表决需要已登录账号。",
                                )),
                        ),
                )
                .child(primary_btn(
                    t,
                    "beta-well-sign-in",
                    t.setting("account.signIn"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Account);
                        cx.notify();
                    },
                )),
        ));
    }

    // Signed-in on beta channel, no active gate tracked (404) or transient fetch error.
    if beta.gate_status.is_none() && beta.my_verdict.is_none() {
        if snap.channel != "beta" {
            return None;
        }
        let has_error = beta.error.is_some();
        let title = if has_error {
            t.tr(
                "Could not load Beta verification status",
                "暂时无法获取 Beta 验收状态",
            )
            .to_owned()
        } else if t.zh {
            format!("v{} 当前没有进行中的 Beta 验收门控", beta.version)
        } else {
            format!("No active Beta verification gate for v{}", beta.version)
        };
        let desc = if has_error {
            t.tr(
                "Check your network connection or try refreshing again.",
                "请检查网络连接后重试刷新。",
            )
        } else {
            t.tr(
                "When this build has an active Beta verification gate, you can confirm or report issues here.",
                "若当前版本开启了 Beta 验收门控，你可以在这里确认正常或反馈问题。",
            )
        };
        let header = if narrow {
            col().gap(px(10.))
        } else {
            row().justify_between().items_center().gap(px(12.))
        };
        return Some(well_shell(
            header
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(desc),
                        ),
                )
                .child(secondary_btn(
                    t,
                    "beta-well-refresh",
                    if has_error {
                        t.tr("Retry", "重试")
                    } else {
                        t.tr("Refresh status", "刷新状态")
                    },
                    None,
                    cx,
                    |this, _, cx| this.refresh_beta_verification(cx),
                )),
        ));
    }

    // Gate already promoted or closed with no user vote.
    if !beta.can_vote && beta.my_verdict.is_none() {
        if snap.channel != "beta" {
            return None;
        }
        let promoted = matches!(
            beta.gate_status.as_deref(),
            Some("rolling_out" | "full" | "paused")
        );
        let title = if promoted {
            if t.zh {
                format!("v{} 已通过 Beta 验收", beta.version)
            } else {
                format!("v{} has passed Beta verification", beta.version)
            }
        } else if t.zh {
            format!("v{} 的 Beta 验收已结束", beta.version)
        } else {
            format!("Beta verification closed for v{}", beta.version)
        };
        return Some(well_shell(
            col().gap(px(2.)).child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(title),
            ),
        ));
    }

    let remaining = beta.min_active_minutes.saturating_sub(beta.active_minutes);
    let settled = beta.settlement_status.as_deref() == Some("settled");
    let max_points = beta.approve_points.max(beta.block_points);
    let community = if beta.min_voters > 0 {
        if t.zh {
            format!(
                "社区确认 {}/{}（通过率 {}%）",
                beta.approves, beta.min_voters, beta.approval_rate
            )
        } else {
            format!(
                "Community {}/{} ({}% approved)",
                beta.approves, beta.min_voters, beta.approval_rate
            )
        }
    } else if t.zh {
        format!("已有 {} 人确认正常", beta.approves)
    } else {
        format!("{} approvals", beta.approves)
    };
    let experience = if beta.eligible {
        if t.zh {
            format!("已体验 {} 分钟", beta.active_minutes)
        } else {
            format!("{} min used", beta.active_minutes)
        }
    } else if t.zh {
        format!(
            "已体验 {}/{} 分钟（还需 {} 分钟可确认正常）",
            beta.active_minutes, beta.min_active_minutes, remaining
        )
    } else {
        format!(
            "{}/{} min used ({} more min needed to approve)",
            beta.active_minutes, beta.min_active_minutes, remaining
        )
    };

    let mut title_row = row().flex_wrap().items_center().gap(px(6.));
    let (title_text, meta_text) = match beta.my_verdict.as_deref() {
        Some("approve") => {
            let title = if t.zh {
                format!("已确认 v{} 运行正常", beta.version)
            } else {
                format!("Confirmed v{} works well", beta.version)
            };
            (title, community)
        }
        Some("block") => {
            let title = if t.zh {
                format!("已为 v{} 反馈阻塞问题", beta.version)
            } else {
                format!("Reported an issue on v{}", beta.version)
            };
            let meta = match beta.my_report_id.as_deref() {
                Some(id) => format!("{community} · #{id}"),
                None => community,
            };
            (title, meta)
        }
        _ => {
            let title = if t.zh {
                format!("Beta 验收表决 · v{}", beta.version)
            } else {
                format!("Beta verification · v{}", beta.version)
            };
            (title, format!("{experience} · {community}"))
        }
    };
    title_row = title_row.child(
        div()
            .text_size(px(t.ui))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("shell-ink"))
            .child(title_text),
    );
    if beta.my_verdict.is_some() {
        if settled {
            let label = match beta.settled_points.filter(|&p| p > 0) {
                Some(pts) => format!("+{pts}"),
                None => t.tr("Settled", "已结算").to_owned(),
            };
            title_row = title_row.child(status_pill(t, PillTone::Success, &label));
        } else {
            title_row = title_row.child(status_pill(
                t,
                PillTone::Neutral,
                t.tr("Pending settlement", "待结算"),
            ));
        }
    } else if max_points > 0 {
        let label = if t.zh {
            format!("最高 +{max_points} 积分")
        } else {
            format!("Up to +{max_points} pts")
        };
        title_row = title_row.child(status_pill(t, PillTone::Accent, &label));
    }

    let mut action_row = row().flex_wrap().items_center().gap(px(8.));
    match beta.my_verdict.as_deref() {
        Some("approve") => {
            action_row = action_row.child(status_pill(
                t,
                PillTone::Success,
                t.tr("Confirmed", "已确认"),
            ));
            if beta.can_vote {
                action_row = action_row.child(ghost_btn(
                    t,
                    "beta-well-found-issue",
                    t.tr("Found an issue later", "后续发现问题"),
                    cx,
                    |this, window, cx| this.toggle_beta_block_drawer(window, cx),
                ));
            }
        }
        Some("block") => {
            if beta.can_vote {
                let mut approve = primary_btn(
                    t,
                    "beta-well-switch-approve",
                    t.tr("Switch to approve", "改为确认正常"),
                    None,
                    cx,
                    |this, _, cx| {
                        if this
                            .live_settings
                            .system
                            .desktop_update
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.beta_status.as_ref())
                            .is_some_and(|b| b.eligible && b.can_vote)
                        {
                            this.approve_beta_verification(cx);
                        }
                    },
                );
                if !beta.eligible || busy {
                    approve = approve.opacity(0.5).cursor_default();
                }
                action_row = action_row.child(approve);
            }
        }
        _ => {
            let mut approve = primary_btn(
                t,
                "beta-well-approve",
                t.tr("Confirm no issues", "确认正常"),
                None,
                cx,
                |this, _, cx| {
                    if this
                        .live_settings
                        .system
                        .desktop_update
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.beta_status.as_ref())
                        .is_some_and(|b| b.eligible && b.can_vote)
                    {
                        this.approve_beta_verification(cx);
                    }
                },
            );
            if !beta.eligible || !beta.can_vote || busy {
                approve = approve.opacity(0.5).cursor_default();
            }
            action_row = action_row.child(approve).child(secondary_btn(
                t,
                "beta-well-report-issue",
                t.tr("Report issue…", "反馈问题…"),
                None,
                cx,
                |this, window, cx| this.toggle_beta_block_drawer(window, cx),
            ));
            if beta.show_prompt {
                action_row = action_row
                    .child(ghost_btn(
                        t,
                        "desktop-update-beta-snooze",
                        t.tr("Remind later", "稍后提醒"),
                        cx,
                        |this, _, cx| this.snooze_beta_verification(cx),
                    ))
                    .child(ghost_btn(
                        t,
                        "desktop-update-beta-dismiss",
                        t.tr("Dismiss", "忽略"),
                        cx,
                        |this, _, cx| this.dismiss_beta_verification(cx),
                    ));
            }
        }
    }

    let top = if narrow {
        col().gap(px(10.))
    } else {
        row().justify_between().items_center().gap(px(12.))
    };
    let mut inner = col().gap(px(10.)).child(
        top.child(
            col().flex_1().min_w_0().gap(px(3.)).child(title_row).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(meta_text),
            ),
        )
        .child(action_row),
    );

    if let Some(err) = state.beta_submit_error.as_deref()
        && !state.beta_drawer_open
    {
        inner = inner.child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(err.to_owned()),
        );
    }

    if state.beta_drawer_open && beta.can_vote {
        let mut drawer = col()
            .gap(px(8.))
            .pt(px(10.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"));
        if let Some(reason_input) = &state.beta_reason {
            drawer = drawer.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .rounded(px(8.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Textarea::new(reason_input)
                            .appearance(false)
                            .bordered(false)
                            .h(px(72.))
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-ink")),
                    ),
            );
        }
        if let Some(err) = state.beta_submit_error.as_deref() {
            drawer = drawer.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(err.to_owned()),
            );
        }
        let footer = if narrow {
            col().gap(px(8.))
        } else {
            row().justify_between().items_center().gap(px(12.))
        };
        drawer = drawer.child(
            footer
                .child(
                    Checkbox::new("beta-well-attach-logs")
                        .label(t.tr(
                            "Attach recent diagnostic logs (last hour)",
                            "附带最近 1 小时诊断日志",
                        ))
                        .checked(!state.beta_skip_report)
                        .disabled(busy)
                        .on_change(cx.listener(|this, &checked, _, cx| {
                            this.set_beta_attach_report(checked, cx);
                        })),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(ghost_btn(
                            t,
                            "beta-well-cancel",
                            t.tr("Cancel", "取消"),
                            cx,
                            |this, window, cx| this.toggle_beta_block_drawer(window, cx),
                        ))
                        .child(primary_btn(
                            t,
                            "beta-well-submit-block",
                            t.tr("Submit feedback", "提交反馈"),
                            None,
                            cx,
                            |this, _, cx| this.submit_beta_block_vote(cx),
                        )),
                ),
        );
        inner = inner.child(drawer);
    }

    Some(well_shell(inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_snapshots_and_rejects_malformed_payloads() {
        let valid = json!({
            "action": "desktopUpdate",
            "revision": 2,
            "current": "0.1.0",
            "development": false,
            "channel": "stable",
            "phase": "available",
            "mode": "install",
            "checked": true,
            "target": "0.1.1",
            "progress": null,
            "canCheck": true,
            "canDownload": true,
            "canInstall": false,
            "canCancel": false,
            "canReveal": false,
            "errorCode": null
        });
        let snap = Snapshot::parse(&valid).expect("valid snapshot");
        assert!(snap.is_available());
        assert_eq!(snap.notes_range(), (Some("0.1.0"), "0.1.1"));
        assert!(!snap.needs_attention());
        assert_eq!(snap.source, "auto");
        assert_eq!(snap.effective_source, "auto");
        assert_eq!(snap.automatic, "download");
        assert!(!snap.skipped);
        assert_eq!(
            release_page_url(snap.target.as_deref()),
            "https://github.com/Ariember/Oinas/releases/tag/v0.1.1"
        );

        let mut installed = valid.clone();
        installed["phase"] = json!("idle");
        installed["target"] = Value::Null;
        installed["updatedFrom"] = json!("0.0.9");
        let snap = Snapshot::parse(&installed).expect("installed update");
        assert_eq!(snap.notes_range(), (Some("0.0.9"), "0.1.0"));

        let mut bad_phase = valid.clone();
        bad_phase["phase"] = json!("arbitrary");
        assert!(Snapshot::parse(&bad_phase).is_none());

        let mut bad_target = valid.clone();
        bad_target["target"] = json!("../evil");
        assert!(Snapshot::parse(&bad_target).is_none());

        let mut bad_progress = valid.clone();
        bad_progress["progress"] = json!(101);
        assert!(Snapshot::parse(&bad_progress).is_none());

        assert_eq!(
            release_page_url(Some("0.0.0")),
            "https://github.com/Ariember/Oinas/releases"
        );
        assert_eq!(
            release_page_url(Some("../escape")),
            "https://github.com/Ariember/Oinas/releases"
        );
    }

    #[test]
    fn parses_skip_auto_restart_and_source_fields_and_suppresses_skipped_availability() {
        let skipped = json!({
            "action": "desktopUpdate",
            "revision": 4,
            "current": "0.1.0",
            "development": false,
            "channel": "stable",
            "source": "auto",
            "effectiveSource": "github",
            "resolvedSourceId": "github",
            "hasMirrors": true,
            "automatic": "restart",
            "phase": "available",
            "mode": "install",
            "checked": true,
            "target": "0.1.1",
            "progress": null,
            "skippedVersion": "0.1.1",
            "skipped": true,
            "autoRestart": null,
            "canCheck": true,
            "canDownload": true,
            "canInstall": false,
            "canCancel": false,
            "canReveal": false,
            "canSkip": false,
            "canUnskip": true,
            "errorCode": null
        });
        let snap = Snapshot::parse(&skipped).expect("valid skipped snapshot");
        assert!(snap.skipped);
        assert!(!snap.is_available());
        assert!(snap.can_unskip);
        assert!(!snap.can_skip);
        assert_eq!(snap.effective_source, "github");
        assert_eq!(snap.resolved_source_id.as_deref(), Some("github"));

        let mut waiting = skipped.clone();
        waiting["phase"] = json!("ready");
        waiting["skipped"] = json!(false);
        waiting["skippedVersion"] = json!(null);
        waiting["autoRestart"] = json!("waiting_idle");
        waiting["canInstall"] = json!(true);
        waiting["canCancel"] = json!(true);
        waiting["canSkip"] = json!(true);
        waiting["canUnskip"] = json!(false);
        let ready = Snapshot::parse(&waiting).expect("valid autoRestart snapshot");
        assert!(ready.is_available());
        assert_eq!(ready.auto_restart.as_deref(), Some("waiting_idle"));

        let mut bad_skip = skipped.clone();
        bad_skip["skippedVersion"] = json!("../bad");
        assert!(Snapshot::parse(&bad_skip).is_none());

        let mut bad_source = skipped.clone();
        bad_source["source"] = json!("electron");
        assert!(Snapshot::parse(&bad_source).is_none());

        let mut bad_source_id = skipped.clone();
        bad_source_id["resolvedSourceId"] = json!("https://download.kettu.sh");
        assert!(Snapshot::parse(&bad_source_id).is_none());

        let mut bad_restart = waiting.clone();
        bad_restart["autoRestart"] = json!("force_kill");
        assert!(Snapshot::parse(&bad_restart).is_none());

        let mut state = State::default();
        assert!(!state.needs_preference_sync());
        state.mark_preferences_changed();
        assert!(state.needs_preference_sync());
    }

    #[test]
    fn parses_updated_from_busy_summary_and_beta_status_and_rejects_malformed_beta() {
        let payload = json!({
            "action": "desktopUpdate",
            "revision": 9,
            "current": "0.1.3-beta.1",
            "updatedFrom": "0.1.0",
            "development": false,
            "channel": "beta",
            "source": "auto",
            "effectiveSource": "auto",
            "resolvedSourceId": "github",
            "hasMirrors": false,
            "automatic": "restart",
            "phase": "ready",
            "mode": "install",
            "checked": true,
            "target": "0.1.4-beta.1",
            "progress": null,
            "skippedVersion": null,
            "skipped": false,
            "autoRestart": "waiting_idle",
            "busySummary": {
                "sessions": 2,
                "waitableSessions": 1,
                "terminals": 1
            },
            "betaStatus": {
                "version": "0.1.3-beta.1",
                "activeMinutes": 15,
                "minActiveMinutes": 10,
                "gateStatus": "testing",
                "approves": 3,
                "minVoters": 5,
                "approvalRate": 100,
                "gateMet": false,
                "approvePoints": 2,
                "blockPoints": 3,
                "myVerdict": null,
                "myReportId": null,
                "settlementStatus": null,
                "settledPoints": null,
                "canVote": true,
                "eligible": true,
                "showPrompt": true,
                "signedIn": true,
                "cloudEnabled": true,
                "hasBackend": true,
                "error": null
            },
            "canCheck": true,
            "canDownload": false,
            "canInstall": true,
            "canCancel": true,
            "canReveal": true,
            "canSkip": true,
            "canUnskip": false,
            "errorCode": null
        });
        let snap = Snapshot::parse(&payload).expect("valid extended snapshot");
        assert_eq!(snap.updated_from.as_deref(), Some("0.1.0"));
        assert_eq!(
            snap.busy_summary,
            Some(BusySummary {
                sessions: 2,
                waitable_sessions: 1,
                terminals: 1,
            })
        );
        let beta = snap.beta_status.expect("beta status");
        assert!(beta.can_vote);
        assert!(beta.show_prompt);
        assert_eq!(beta.gate_status.as_deref(), Some("testing"));

        let mut bad_updated_from = payload.clone();
        bad_updated_from["updatedFrom"] = json!("../0.1.0");
        assert!(Snapshot::parse(&bad_updated_from).is_none());

        let mut bad_verdict = payload.clone();
        bad_verdict["betaStatus"]["myVerdict"] = json!("malicious");
        assert!(Snapshot::parse(&bad_verdict).is_none());

        let mut bad_gate = payload.clone();
        bad_gate["betaStatus"]["gateStatus"] = json!("unknown_gate");
        assert!(Snapshot::parse(&bad_gate).is_none());
    }
}
