//! Machine-local permissions and storage. These do not share the patch
//! allowlist used for settings an agent may change.
use crate::{
    Workbench,
    actions::Overlay,
    settings::{SectionId, Settings},
};
use gpui::{
    Context, FocusHandle, Keystroke, PathPromptOptions, PromptButton, PromptLevel, Subscription,
    Window,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Permission {
    Computer,
    RemoteAutomation,
    Pause,
    Passwords,
    ProjectFiles,
}

impl Permission {
    pub(crate) fn read(self, s: &Settings) -> bool {
        match self {
            Self::Computer => s.computer_use_enabled,
            Self::RemoteAutomation => s.computer_use_remote_agent,
            Self::Pause => s.computer_use_pause_on_use,
            Self::Passwords => s.agent_passwords,
            Self::ProjectFiles => s.artifacts_mirror_workspace,
        }
    }
    fn write(self, s: &mut Settings, value: bool) {
        match self {
            Self::Computer => s.computer_use_enabled = value,
            Self::RemoteAutomation => s.computer_use_remote_agent = value,
            Self::Pause => s.computer_use_pause_on_use = value,
            Self::Passwords => s.agent_passwords = value,
            Self::ProjectFiles => s.artifacts_mirror_workspace = value,
        }
    }
    fn field(self) -> &'static str {
        match self {
            Self::Computer => "enabled",
            Self::RemoteAutomation => "allowRemoteAgentAutomation",
            Self::Pause => "pauseOnUse",
            Self::Passwords => "agentPasswords",
            Self::ProjectFiles => "documentProjectFiles",
        }
    }
    pub(crate) fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Computer => ("computer.enabled.name", "computer.enabled.description"),
            Self::RemoteAutomation => (
                "computer.allowRemoteAgentAutomation.name",
                "computer.allowRemoteAgentAutomation.description",
            ),
            Self::Pause => (
                "computer.pauseOnUse.name",
                "computer.pauseOnUse.description",
            ),
            Self::Passwords => (
                "general.agentPasswords.name",
                "general.agentPasswords.description",
            ),
            Self::ProjectFiles => (
                "artifacts.documents.projectFiles.name",
                "artifacts.documents.projectFiles.description",
            ),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Application {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemPermissionState {
    Loading,
    Granted,
    Off,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn classify_system_permission_state(
    value: Option<&str>,
    loading: bool,
) -> SystemPermissionState {
    if loading {
        return SystemPermissionState::Loading;
    }
    if value == Some("granted") {
        SystemPermissionState::Granted
    } else {
        SystemPermissionState::Off
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn system_permission_pane_url(kind: &str) -> Option<&'static str> {
    match kind {
        "full-disk-access" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        }
        "accessibility" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        }
        "screen-recording" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        }
        _ => None,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn kettu_app_bundle_for_current_process() -> Option<&'static PathBuf> {
    static BUNDLE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    BUNDLE
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| kettu_app_bundle_path(&exe))
        })
        .as_ref()
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn kettu_app_bundle_path(exec_path: &std::path::Path) -> Option<PathBuf> {
    let mut outermost = None;
    for ancestor in exec_path.ancestors() {
        if ancestor
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            outermost = Some(ancestor.to_path_buf());
        }
    }
    outermost
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Permissions {
    pub(crate) driver: bool,
    #[serde(default)]
    pub(crate) driver_invalid: bool,
    #[cfg(any(target_os = "macos", test))]
    #[serde(default)]
    pub(crate) full_disk_access: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) accessibility: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) screen_recording: Option<String>,
    pub(crate) session_type: Option<String>,
    enabled: bool,
    allow_remote_agent_automation: bool,
    pause_on_use: bool,
    stop_shortcut: String,
    agent_passwords: bool,
    document_project_files: bool,
    artifacts_builtin_mcp: bool,
    pub(crate) allowed_apps: Vec<Application>,
}

impl Permissions {
    fn install(&self, settings: &mut Settings) {
        settings.computer_use_enabled = self.enabled;
        settings.computer_use_remote_agent = self.allow_remote_agent_automation;
        settings.computer_use_pause_on_use = self.pause_on_use;
        settings
            .computer_stop_shortcut
            .clone_from(&self.stop_shortcut);
        settings.agent_passwords = self.agent_passwords;
        settings.artifacts_mirror_workspace = self.document_project_files;
        settings.artifacts_builtin_mcp = self.artifacts_builtin_mcp;
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Folders {
    pub(crate) profile: PathBuf,
    pub(crate) scratch_root: Option<String>,
    scratch_session_subdirs: Option<bool>,
}

#[derive(Deserialize)]
pub(crate) struct BrowserSite {
    pub(crate) name: String,
    pub(crate) projects: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct BrowserSites {
    revision: u64,
    pub(crate) sites: Vec<BrowserSite>,
    removed: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct BroughtSite {
    pub(crate) site: String,
    pub(crate) browser: String,
    pub(crate) profile: String,
    pub(crate) at: u64,
}

#[derive(Deserialize)]
pub(crate) struct BroughtSites {
    revision: u64,
    pub(crate) sites: Vec<BroughtSite>,
    removed: Option<String>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) browser_sites: Option<BrowserSites>,
    pub(crate) sites_request: Option<u32>,
    pub(crate) sites_failed: bool,
    sites_epoch: Option<usize>,
    pub(crate) brought_sites: Option<BroughtSites>,
    pub(crate) brought_request: Option<u32>,
    pub(crate) brought_failed: bool,
    brought_epoch: Option<usize>,
    pub(crate) show_all_brought: bool,
    pub(crate) permissions: Option<Permissions>,
    pub(crate) permission_request: Option<u32>,
    pub(crate) permission_failed: bool,
    pub(crate) folders: Option<Folders>,
    pub(crate) folder_request: Option<u32>,
    pub(crate) folder_failed: bool,
    pub(crate) remove_request: Option<(u32, bool)>,
    pub(crate) stop_focus: Option<FocusHandle>,
    pub(crate) shortcut_error: Option<String>,
    blur: Option<Subscription>,
    reload_apps: bool,
}

impl State {
    pub(crate) fn invalidate_permissions(&mut self) {
        self.permissions = None;
        self.permission_failed = false;
        self.reload_apps = self.permission_request.is_some();
    }
}

fn stop_accelerator(stroke: &Keystroke) -> Option<String> {
    let m = stroke.modifiers;
    let mut keys = Vec::new();
    if m.control {
        keys.push("Control");
    }
    if m.alt {
        keys.push("Alt");
    }
    if m.shift {
        keys.push("Shift");
    }
    if m.platform {
        keys.push(if cfg!(target_os = "macos") {
            "Command"
        } else {
            "Super"
        });
    }
    if keys.len() < 2 {
        return None;
    }
    let key = stroke.key.to_ascii_uppercase();
    let name = match key.as_str() {
        "SPACE" | " " => "Space",
        "TAB" => "Tab",
        "UP" => "Up",
        "DOWN" => "Down",
        "LEFT" => "Left",
        "RIGHT" => "Right",
        "HOME" => "Home",
        "END" => "End",
        "PAGEUP" => "PageUp",
        "PAGEDOWN" => "PageDown",
        "INSERT" => "Insert",
        "DELETE" => "Delete",
        v if v.len() == 1
            && (v.as_bytes()[0].is_ascii_alphanumeric() || ".,;'/\\[]\u{60}=-".contains(v)) =>
        {
            v
        }
        v if v
            .strip_prefix('F')
            .and_then(|s| s.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n)) =>
        {
            v
        }
        _ => return None,
    };
    keys.push(name);
    Some(keys.join("+"))
}

impl Workbench {
    pub(crate) fn ensure_desktop_permissions(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.preferences;
        if state.stop_focus.is_none() {
            state.stop_focus = Some(cx.focus_handle().tab_stop(true));
        }
        if self.live.is_some()
            && state.permission_request.is_none()
            && state.permissions.is_none()
            && !state.permission_failed
        {
            self.request_permission_change(json!({"action":"desktopPermissions"}), cx);
        }
    }

    pub(crate) fn ensure_browser_sites(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.preferences.sites_epoch != Some(self.settings.scroll_epoch) {
            self.request_browser_sites(None, cx);
        }
    }

    pub(crate) fn ensure_brought_sites(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.preferences.brought_epoch != Some(self.settings.scroll_epoch) {
            self.request_brought_sites(None, cx);
        }
    }

    pub(crate) fn request_brought_sites(&mut self, site: Option<String>, cx: &mut Context<Self>) {
        let prefs = &self.live_settings.preferences;
        if self.is_remote_workspace() || self.live.is_none() || prefs.brought_request.is_some() {
            return;
        }
        let request = if let Some(site) = site {
            let Some(list) = prefs.brought_sites.as_ref() else {
                return;
            };
            json!({"action":"removeBroughtSite","revision":list.revision,"site":site})
        } else {
            json!({"action":"broughtSites"})
        };
        let token = self.send_service("settings", self.active, request, cx);
        let prefs = &mut self.live_settings.preferences;
        prefs.brought_request = token;
        prefs.brought_failed = token.is_none();
        prefs.brought_epoch = Some(self.settings.scroll_epoch);
        cx.notify();
    }

    pub(crate) fn toggle_show_all_brought(&mut self, cx: &mut Context<Self>) {
        self.live_settings.preferences.show_all_brought =
            !self.live_settings.preferences.show_all_brought;
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn open_system_permission_settings(
        &mut self,
        kind: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            return;
        }
        if kind == "full-disk-access" {
            if let Some(url) = system_permission_pane_url(kind) {
                cx.open_url(url);
            }
            if self.live.is_some() {
                self.request_permission_change(json!({"action":"desktopPermissions"}), cx);
            }
            return;
        }
        self.request_computer_permission(kind, cx);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn reveal_kettu_app_bundle(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        let Some(bundle) = kettu_app_bundle_for_current_process().cloned() else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg("-R")
                    .arg(&bundle)
                    .status();
            })
            .detach();
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn request_computer_permission(
        &mut self,
        kind: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            return;
        }
        if self.live.is_none() {
            let section = match kind {
                "accessibility" => "Privacy_Accessibility",
                "screen-recording" => "Privacy_ScreenCapture",
                _ => return,
            };
            cx.open_url(&format!(
                "x-apple.systempreferences:com.apple.preference.security?{section}"
            ));
            return;
        }
        self.request_permission_change(
            json!({"action":"requestComputerPermission","kind":kind}),
            cx,
        );
    }

    pub(crate) fn request_browser_sites(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let prefs = &self.live_settings.preferences;
        if self.is_remote_workspace() || self.live.is_none() || prefs.sites_request.is_some() {
            return;
        }
        let request = if let Some(index) = index {
            let Some(sites) = prefs.browser_sites.as_ref() else {
                return;
            };
            if index >= sites.sites.len() {
                return;
            }
            json!({"action":"removeBrowserSite","revision":sites.revision,"index":index})
        } else {
            json!({"action":"browserSites"})
        };
        let token = self.send_service("settings", self.active, request, cx);
        let prefs = &mut self.live_settings.preferences;
        prefs.sites_request = token;
        prefs.sites_failed = token.is_none();
        prefs.sites_epoch = Some(self.settings.scroll_epoch);
        cx.notify();
    }

    pub(crate) fn request_permission_change(&mut self, request: Value, cx: &mut Context<Self>) {
        if self.is_remote_workspace()
            || self.live.is_none()
            || self.live_settings.preferences.permission_request.is_some()
        {
            return;
        }
        let token = self.send_service("settings", self.active, request, cx);
        let state = &mut self.live_settings.preferences;
        state.permission_request = token;
        state.permission_failed = token.is_none();
        cx.notify();
    }

    fn commit_permission_change(
        &mut self,
        permission: Permission,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            permission.write(&mut self.settings, value);
            cx.notify();
            return;
        }
        if self.is_remote_workspace() || self.live_settings.preferences.permissions.is_none() {
            return;
        }
        self.request_permission_change(json!({
            "action":"setDesktopPermission","field":permission.field(),"value":value,
            "confirmed":matches!(permission,Permission::RemoteAutomation|Permission::Passwords) && value
        }),cx);
    }

    pub(crate) fn toggle_permission(
        &mut self,
        permission: Permission,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = !permission.read(&self.settings);
        if value
            && matches!(
                permission,
                Permission::RemoteAutomation | Permission::Passwords
            )
        {
            let t = self.theme;
            let (title, desc) = permission.labels();
            let result = window.prompt(
                PromptLevel::Warning,
                t.setting(title),
                Some(t.setting(desc)),
                &[
                    PromptButton::cancel(t.tr("Cancel", "取消")),
                    PromptButton::new(t.tr("Allow", "允许")),
                ],
                cx,
            );
            cx.spawn(async move |this, cx| {
                if matches!(result.await, Ok(1)) {
                    let _ = this.update(cx, |this, cx| {
                        if this.overlay == Some(Overlay::Settings)
                            && this.settings.section == SectionId::Permissions
                        {
                            this.commit_permission_change(permission, true, cx);
                        }
                    });
                }
            })
            .detach();
        } else {
            self.commit_permission_change(permission, value, cx);
        }
    }

    pub(crate) fn edit_computer_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.preferences;
        let Some(handle) = state.stop_focus.clone() else {
            return;
        };
        self.settings.computer_stop_recording = !self.settings.computer_stop_recording;
        state.shortcut_error = None;
        state.blur = None;
        if self.settings.computer_stop_recording {
            handle.focus(window, cx);
            state.blur = Some(cx.on_blur(&handle, window, |this, _, cx| {
                this.settings.computer_stop_recording = false;
                this.live_settings.preferences.shortcut_error = None;
                cx.notify();
            }));
        }
        cx.notify();
    }

    pub(crate) fn record_computer_stop(
        &mut self,
        stroke: Option<&Keystroke>,
        cx: &mut Context<Self>,
    ) {
        if stroke.is_some_and(|s| s.key == "escape") {
            self.settings.computer_stop_recording = false;
            self.live_settings.preferences.shortcut_error = None;
            cx.notify();
            return;
        }
        let default = if cfg!(target_os = "macos") {
            "Control+Alt+Command+."
        } else {
            "Control+Alt+Shift+."
        };
        let next = if let Some(stroke) = stroke {
            let Some(next) = stop_accelerator(stroke) else {
                let msg = if cfg!(target_os = "macos") {
                    self.theme.setting("computer.stopShortcut.invalidMac")
                } else {
                    self.theme.setting("computer.stopShortcut.invalid")
                };
                self.live_settings.preferences.shortcut_error = Some(msg.into());
                cx.notify();
                return;
            };
            next
        } else {
            default.to_owned()
        };
        if let Some(message) = self.computer_stop_conflict(&next) {
            self.live_settings.preferences.shortcut_error = Some(message);
            cx.notify();
            return;
        }
        let value = if next == default { String::new() } else { next };
        self.settings.computer_stop_recording = false;
        let state = &mut self.live_settings.preferences;
        state.blur = None;
        state.shortcut_error = None;
        if self.live.is_none() {
            self.settings.computer_stop_shortcut = value;
        } else {
            self.request_permission_change(
                json!({"action":"setDesktopPermission","field":"stopShortcut","value":value}),
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn ensure_desktop_folders(&mut self, cx: &mut Context<Self>) {
        let state = &self.live_settings.preferences;
        if self.live.is_some()
            && state.folders.is_none()
            && state.folder_request.is_none()
            && !state.folder_failed
        {
            self.request_desktop_folders(json!({"action":"desktopFolders"}), cx);
        }
    }

    pub(crate) fn request_desktop_folders(&mut self, payload: Value, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || self.live_settings.preferences.folder_request.is_some() {
            return;
        }
        if self.live.is_none() {
            let folders = self
                .live_settings
                .preferences
                .folders
                .get_or_insert_default();
            folders.scratch_root = payload["path"].as_str().map(str::to_owned);
            if folders.scratch_root.is_none() {
                self.settings.scratch_session_subdirs = true;
            }
            cx.notify();
            return;
        }
        let token = self.send_service("settings", self.active, payload, cx);
        self.live_settings.preferences.folder_request = token;
        self.live_settings.preferences.folder_failed = token.is_none();
        cx.notify();
    }

    pub(crate) fn pick_scratch_root(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        let live = self.live.is_some();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = dialog.await;
            let _ = this.update(cx, |this, cx| {
                if live != this.live.is_some() || this.is_remote_workspace() {
                    return;
                }
                match result {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 && paths[0].to_str().is_some() => {
                        this.request_desktop_folders(
                            json!({"action":"setScratchRoot","path":paths[0]}),
                            cx,
                        );
                    }
                    _ => this.live_settings.preferences.folder_failed = true,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn review_remove_all_sessions(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self.live_settings.preferences.remove_request.is_some()
        {
            return;
        }
        self.request_remove_sessions(false, json!({"action":"reviewRemoveSessions"}), cx);
    }

    fn request_remove_sessions(&mut self, approved: bool, payload: Value, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.preferences.remove_request = Some((token, approved));
        } else {
            self.notice(
                self.theme
                    .tr("Could not read the session list.", "无法读取会话列表。"),
                cx,
            );
        }
        cx.notify();
    }

    fn review_session_count(
        &mut self,
        count: u64,
        sequence: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay != Some(Overlay::Settings)
            || self.settings.section != SectionId::Storage
            || self.is_remote_workspace()
        {
            return;
        }
        let t = self.theme;
        if count == 0 {
            self.notice(
                t.tr("There are no sessions to remove.", "没有可移除的会话。"),
                cx,
            );
            return;
        }
        let title = (if count == 1 && !t.zh {
            t.setting("advanced.removeSessions.dialogTitle_one")
        } else {
            t.setting("advanced.removeSessions.dialogTitle_other")
        })
        .replace("{{count}}", &count.to_string());
        let confirm = (if count == 1 && !t.zh {
            t.setting("advanced.removeSessions.confirm_one")
        } else {
            t.setting("advanced.removeSessions.confirm_other")
        })
        .replace("{{count}}", &count.to_string());
        let result = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(t.setting("advanced.removeSessions.dialogDescription")),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(confirm),
            ],
            cx,
        );
        cx.spawn(async move|this,cx|{
            if !matches!(result.await, Ok(1)){return;}
            let _=this.update(cx,|this,cx|{
                if this.overlay==Some(Overlay::Settings) && this.settings.section==SectionId::Storage {
                    this.request_remove_sessions(true,json!({"action":"confirmRemoveSessions","sequence":sequence,"count":count,"confirmed":true}),cx);
                }
            });
        }).detach();
    }

    pub(super) fn receive_desktop_preferences(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let data = result.as_ref().ok();
        let state = &mut self.live_settings.preferences;
        if token == 0 {
            return match data.and_then(|v| v["event"].as_str()) {
                Some("computerAppsChanged") => {
                    if state.permission_request.is_some() {
                        state.reload_apps = true;
                    } else {
                        self.request_permission_change(json!({"action":"desktopPermissions"}), cx);
                    }
                    true
                }
                Some("computerAppError") => {
                    self.notice(
                        self.theme
                            .tr("Could not save the app permission.", "无法保存应用权限。"),
                        cx,
                    );
                    true
                }
                _ => false,
            };
        }
        if state.permission_request == Some(token) {
            state.permission_request = None;
            if let Some(status) =
                data.and_then(|v| serde_json::from_value::<Permissions>(v.clone()).ok())
            {
                status.install(&mut self.settings);
                state.permissions = Some(status);
                state.permission_failed = false;
            } else {
                state.permission_failed = true;
            }
            if std::mem::take(&mut state.reload_apps) {
                self.request_permission_change(json!({"action":"desktopPermissions"}), cx);
            }
        } else if state.sites_request == Some(token) {
            state.sites_request = None;
            if let Some(list) =
                data.and_then(|v| serde_json::from_value::<BrowserSites>(v.clone()).ok())
            {
                let removed = list.removed.clone();
                state.browser_sites = Some(list);
                state.sites_failed = false;
                if let Some(name) = removed {
                    self.notice(
                        self.theme
                            .setting("browser.allowedSites.removed")
                            .replace("{{origin}}", &name),
                        cx,
                    );
                }
            } else {
                state.sites_failed = true;
            }
        } else if state.brought_request == Some(token) {
            state.brought_request = None;
            if let Some(list) =
                data.and_then(|v| serde_json::from_value::<BroughtSites>(v.clone()).ok())
            {
                let removed = list.removed.clone();
                state.brought_sites = Some(list);
                state.brought_failed = false;
                if let Some(site) = removed {
                    self.notice(
                        self.theme
                            .setting("browser.signIns.removed")
                            .replace("{{site}}", &site),
                        cx,
                    );
                }
            } else {
                state.brought_failed = true;
            }
        } else if state.folder_request == Some(token) {
            state.folder_request = None;
            if let Some(folders) = data
                .and_then(|v| serde_json::from_value::<Folders>(v.clone()).ok())
                .filter(|paths| paths.profile.is_absolute())
            {
                if folders.scratch_root.is_none() && folders.scratch_session_subdirs == Some(true) {
                    self.settings.scratch_session_subdirs = true;
                }
                state.folders = Some(folders);
                state.folder_failed = false;
            } else {
                state.folder_failed = true;
            }
        } else if let Some((_, approved)) = state.remove_request.take_if(|(id, _)| *id == token) {
            if approved && data.is_some_and(|v| v["removed"].as_u64().is_some_and(|n| n > 0)) {
                if let Some(live) = &mut self.live {
                    live.archives = Default::default();
                }
                self.refresh_admin_storage_stats(cx);
                self.notice(self.theme.setting("advanced.removeSessions.removed"), cx);
            } else if !approved
                && let Some((count, sequence)) =
                    data.and_then(|v| Some((v["count"].as_u64()?, v["sequence"].as_u64()?)))
            {
                self.review_session_count(count, sequence, window, cx);
            } else {
                self.notice(
                    self.theme.tr(
                        "Could not remove the sessions. Review the list and try again.",
                        "无法移除会话，请检查会话列表后重试。",
                    ),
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_keys_require_two_modifiers_and_keep_platform_keys() {
        let mut stroke = Keystroke {
            key: ".".into(),
            ..Keystroke::default()
        };
        stroke.modifiers.control = true;
        assert_eq!(stop_accelerator(&stroke), None);
        stroke.modifiers.alt = true;
        assert_eq!(stop_accelerator(&stroke).as_deref(), Some("Control+Alt+."));
        stroke.key = "enter".into();
        assert_eq!(stop_accelerator(&stroke), None);
        stroke.key = "F24".into();
        assert_eq!(
            stop_accelerator(&stroke).as_deref(),
            Some("Control+Alt+F24")
        );
    }

    #[test]
    fn deserializes_macos_computer_permissions_and_brought_sites() {
        let perms: Permissions = serde_json::from_value(json!({
            "driver": true,
            "driverInvalid": false,
            "fullDiskAccess": "granted",
            "accessibility": "granted",
            "screenRecording": "not-determined",
            "sessionType": null,
            "enabled": true,
            "allowRemoteAgentAutomation": false,
            "pauseOnUse": true,
            "stopShortcut": "",
            "agentPasswords": false,
            "documentProjectFiles": false,
            "artifactsBuiltinMcp": true,
            "allowedApps": []
        }))
        .expect("permissions payload");
        assert_eq!(perms.full_disk_access.as_deref(), Some("granted"));
        assert_eq!(perms.accessibility.as_deref(), Some("granted"));
        assert_eq!(perms.screen_recording.as_deref(), Some("not-determined"));

        let legacy_perms: Permissions = serde_json::from_value(json!({
            "driver": false,
            "accessibility": null,
            "screenRecording": null,
            "sessionType": null,
            "enabled": false,
            "allowRemoteAgentAutomation": false,
            "pauseOnUse": false,
            "stopShortcut": "",
            "agentPasswords": false,
            "documentProjectFiles": false,
            "artifactsBuiltinMcp": false,
            "allowedApps": []
        }))
        .expect("legacy permissions payload without fullDiskAccess");
        assert_eq!(legacy_perms.full_disk_access, None);

        assert_eq!(
            classify_system_permission_state(None, true),
            SystemPermissionState::Loading
        );
        assert_eq!(
            classify_system_permission_state(Some("granted"), false),
            SystemPermissionState::Granted
        );
        assert_eq!(
            classify_system_permission_state(Some("denied"), false),
            SystemPermissionState::Off
        );
        assert_eq!(
            classify_system_permission_state(Some("unknown"), false),
            SystemPermissionState::Off
        );
        assert_eq!(
            classify_system_permission_state(None, false),
            SystemPermissionState::Off
        );
        assert_eq!(
            system_permission_pane_url("full-disk-access"),
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        );
        assert_eq!(
            system_permission_pane_url("accessibility"),
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        );
        assert_eq!(
            system_permission_pane_url("screen-recording"),
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        );
        assert_eq!(system_permission_pane_url("other"), None);
        assert_eq!(
            kettu_app_bundle_path(std::path::Path::new(
                "/Applications/Kettu.app/Contents/MacOS/kettu-desktop"
            )),
            Some(PathBuf::from("/Applications/Kettu.app"))
        );
        assert_eq!(
            kettu_app_bundle_path(std::path::Path::new(
                "/Applications/Kettu.app/Contents/Frameworks/Helper.app/Contents/MacOS/helper"
            )),
            Some(PathBuf::from("/Applications/Kettu.app"))
        );
        assert_eq!(
            kettu_app_bundle_path(std::path::Path::new("/usr/local/bin/kettu-desktop")),
            None
        );

        let brought: BroughtSites = serde_json::from_value(json!({
            "revision": 3,
            "removed": "github.com",
            "sites": [{
                "site": "linear.app",
                "browser": "chrome",
                "profile": "Default",
                "at": 1_700_000_000_000u64
            }]
        }))
        .expect("brought sites payload");
        assert_eq!(brought.revision, 3);
        assert_eq!(brought.removed.as_deref(), Some("github.com"));
        assert_eq!(brought.sites.len(), 1);
        assert_eq!(brought.sites[0].site, "linear.app");
    }
}
