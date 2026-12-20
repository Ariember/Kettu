//! An installed theme is switched atomically when its last validated batch
//! arrives. Client appearance is shared by all windows, never a remote host.
mod art;
mod export;
mod layers;
mod manager;
mod pack;
mod package;
mod paint;
mod recovery;
mod syntax;
pub(crate) use syntax::{apply_syntax, syntax_color, syntax_style};
mod typeface;
#[cfg(feature = "visual-tests")]
pub(crate) mod visual;
mod wire;
pub(crate) use paint::radius as length;
pub(crate) use paint::{
    agent_icon, color, custom, file_icon, heading, protected, radius, secure_dialog, ui_icon,
};

use super::*;
use crate::settings::sounds::Scenario;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use wire::{Package, ResourcePage};

const ICON_NAMES: &[&str] = include!(concat!(env!("OUT_DIR"), "/theme-icon-names.rs"));

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum RequestKind {
    #[default]
    Read,
    PackageChange,
    CssOpen,
    CssSave,
    Reset,
    Darken,
    Preview,
    Bundle(package::Op),
    Export,
    Reveal,
}

impl RequestKind {
    fn for_action(action: &Value) -> Self {
        match action.as_str() {
            Some("themeCssOpen") => Self::CssOpen,
            Some("themeCssSave") => Self::CssSave,
            Some("themeReset") => Self::Reset,
            Some("themePreview" | "themePreviewAssets") => Self::Preview,
            Some("themePackagePrepare") => Self::Bundle(package::Op::Prepare),
            Some("themePackagePage") => Self::Bundle(package::Op::Page),
            Some("themePackageReview") => Self::Bundle(package::Op::Review),
            Some("themePackagePublish") => Self::Bundle(package::Op::Publish),
            Some("themePackageRelease") => Self::Bundle(package::Op::Release),
            Some("themeExport") => Self::Export,
            Some("themeReveal") => Self::Reveal,
            Some("themeInstall" | "themeRemove" | "themeReplace") => Self::PackageChange,
            _ => Self::Read,
        }
    }
}

#[derive(Default)]
pub(super) struct NativeThemes {
    active: Package,
    #[cfg(feature = "visual-tests")]
    visual_scroll: Option<gpui::ScrollHandle>,
    pending: Option<u32>,
    request: RequestKind,
    staging: Option<Package>,
    seen: Option<(String, Value, bool)>,
    reload: bool,
    error: Option<String>,
    manager: manager::Manager,
    dialog: Option<package::Dialog>,
    recovery: recovery::Recovery,
}

impl NativeThemes {
    fn changed_during_request(
        &self,
        prefs: &(String, Value, bool),
        manifest: &wire::Manifest,
    ) -> bool {
        self.seen.as_ref().is_some_and(|seen| {
            seen.2 != prefs.2
                || ((seen.0 != prefs.0 || seen.1 != prefs.1)
                    && (manifest.chosen != prefs.0 || !manifest.mix.follows(&prefs.1)))
        })
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Replace {
    token: String,
    name: String,
    installed_name: String,
}

impl Settings {
    #[cfg(windows)]
    pub(crate) fn theme_app(&self, dark: bool) -> Option<Arc<image::RgbaImage>> {
        self.appearance.themes.active.art.apps[usize::from(dark)].clone()
    }

    #[cfg(windows)]
    pub(crate) fn theme_tray(&self, dark: bool) -> Option<Arc<image::RgbaImage>> {
        self.appearance.themes.active.art.trays[usize::from(dark)].clone()
    }

    pub(crate) fn theme_sound(&self, scenario: Scenario) -> Option<Arc<[u8]>> {
        self.appearance.themes.active.sound(scenario)
    }

    pub(super) fn themed_font_family(&self, key: &str) -> Option<&'static str> {
        self.appearance.themes.active.face(key)
    }

    pub(super) fn theme_name(&self) -> &str {
        let name = &self.appearance.themes.active.manifest.name;
        if name.is_empty() { "Kettu" } else { name }
    }

    pub(super) fn theme_failed(&self) -> bool {
        self.appearance.themes.active.manifest.fallback
    }

    pub(crate) fn theme_dark(&self, user_dark: bool) -> bool {
        match self.appearance.themes.active.manifest.pinned.as_deref() {
            Some("dark") => true,
            Some("light") => false,
            _ => user_dark,
        }
    }

    pub(super) fn theme_reduces_motion(&self) -> bool {
        self.appearance
            .themes
            .active
            .variant(self.last_theme_dark.unwrap_or(false))
            .reduce_motion
    }

    pub(crate) fn sync_theme_mode(&self, dark: bool) {
        paint::mode(dark)
    }
}

impl Workbench {
    fn theme_prefs(&self) -> (String, Value, bool) {
        (
            self.settings.color_theme.clone(),
            self.settings.theme_mix.clone(),
            self.theme.zh,
        )
    }

    pub(crate) fn disconnect_native_themes(&mut self) {
        // Keep already committed local assets available offline. All request
        // IDs and replacement confirmations are tied to the previous host.
        let state = &mut self.settings.appearance.themes;
        state.pending = None;
        state.request = RequestKind::default();
        state.staging = None;
        state.seen = None;
        state.recovery.leaving = false;
        state.reload = false;
        state.manager = manager::Manager::default();
        state.dialog = None;
    }

    pub(crate) fn sync_native_theme(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.pending.is_none()
            && state.seen.as_ref().is_none_or(|(id, mix, zh)| {
                id != &self.settings.color_theme
                    || mix != &self.settings.theme_mix
                    || *zh != self.theme.zh
            })
        {
            self.refresh_native_themes(cx);
        }
    }

    pub(crate) fn refresh_native_themes(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        if self.settings.appearance.themes.pending.is_some() {
            self.settings.appearance.themes.reload = true;
            return;
        }
        let prefs = self.theme_prefs();
        let state = &mut self.settings.appearance.themes;
        state.seen = Some(prefs);
        let mut request = json!({"action":"themeState","icons":ICON_NAMES});
        if let Some(reason) = state.recovery.reason
            && !state.recovery.leaving
        {
            request["safeMode"] = json!(reason);
        }
        self.send_theme_action(request, cx)
    }

    fn send_theme_action(&mut self, mut data: Value, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self.settings.appearance.themes.pending.is_some()
        {
            return;
        }
        if data["action"] != "themeState" && data["action"] != "themeAssets" {
            data["generation"] = json!(self.settings.appearance.themes.active.manifest.generation);
        }
        let continuation = matches!(
            data["action"].as_str(),
            Some("themeAssets" | "themePreviewAssets")
        );
        let kind = if data["action"] == "themeEdit" && data["field"] == "darken" {
            RequestKind::Darken
        } else {
            RequestKind::for_action(&data["action"])
        };
        let token = self.send_service("settings", self.active, data, cx);
        let state = &mut self.settings.appearance.themes;
        state.pending = token;
        state.request = kind;
        if token.is_none() {
            if matches!(kind, RequestKind::Bundle(_)) {
                state.request = RequestKind::default();
                self.package_failure("request_failed", cx);
            } else {
                self.theme_error("request_failed", cx)
            }
        } else {
            if !continuation {
                state.error = None;
            }
            cx.notify();
        }
    }

    fn theme_error(&mut self, code: &str, cx: &mut Context<Self>) {
        if self.settings.appearance.themes.request == RequestKind::CssSave {
            self.css_error(code, cx);
        }
        let state = &mut self.settings.appearance.themes;
        state.pending = None;
        state.request = RequestKind::default();
        state.staging = None;
        state.recovery.leaving = false;
        if state.recovery.reason.is_some() {
            state.active.manifest.safe_mode = None;
        }
        if std::mem::take(&mut state.reload) {
            self.refresh_native_themes(cx);
        }
        self.theme_notice(code, cx);
    }

    fn theme_notice(&mut self, code: &str, cx: &mut Context<Self>) {
        let t = self.theme;
        let message = match code {
            "invalid_request" | "invalid-field" | "invalid-asset" | "unsafe-path"
            | "invalid-font" | "too-large" | "disallowed-file" | "invalid-css" | "unreadable" => t
                .tr(
                    "This theme could not be read or validated.",
                    "无法读取或验证此主题。",
                ),
            "export" => t.tr("Could not export this theme.", "无法导出此主题。"),
            "reveal" => t.tr(
                "Could not show this theme in the file manager.",
                "无法在文件管理器中显示此主题。",
            ),
            "preference" => t.tr(
                "The theme preference could not be saved.",
                "无法保存主题偏好。",
            ),
            "cloud-off" => t.tr(
                "Turn on Kettu Cloud to install a Marketplace theme.",
                "请开启 Kettu 云以安装市场主题。",
            ),
            "signed-out" => t.tr(
                "Sign in before installing this theme.",
                "请先登录再安装此主题。",
            ),
            "conflict" | "not_found" => t.tr(
                "The installed theme changed. Reload the list and try again.",
                "已安装的主题发生了变化，请刷新列表后重试。",
            ),
            _ => t.tr("Could not load the selected theme.", "无法载入所选主题。"),
        };
        self.settings.appearance.themes.error = Some(message.to_owned());
        self.notice(message, cx);
        cx.notify()
    }

    pub(crate) fn pending_theme_response(&self, token: u32) -> bool {
        self.settings.appearance.themes.pending == Some(token)
    }

    pub(crate) fn receive_native_theme(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let RequestKind::Bundle(op) = self.settings.appearance.themes.request {
            self.receive_theme_package(op, result, window, cx);
            return;
        }
        let mut data = match result {
            Ok(data) => data,
            Err(code) => {
                let code = match self.settings.appearance.themes.request {
                    RequestKind::Reveal => "reveal",
                    RequestKind::Export => "export",
                    _ => &code,
                };
                self.theme_error(code, cx);
                return;
            }
        };
        if matches!(
            self.settings.appearance.themes.request,
            RequestKind::CssOpen | RequestKind::CssSave
        ) && self.receive_theme_css(&mut data, window, cx)
        {
            return;
        }
        // Only open an OS save dialog in response to a matching explicit
        // export request. A theme refresh or a preference sync cannot open it.
        let state = &mut self.settings.appearance.themes;
        let request = std::mem::take(&mut state.request);
        let preview = request == RequestKind::Preview;
        match request {
            RequestKind::Export => {
                state.pending = None;
                if std::mem::take(&mut state.reload) {
                    self.refresh_native_themes(cx);
                } else if self.page == Page::Marketplace && state.recovery.reason.is_none() {
                    self.export_native_theme(data["exported"].take(), cx);
                }
                cx.notify();
                return;
            }
            RequestKind::Reveal => {
                state.pending = None;
                if std::mem::take(&mut state.reload) {
                    self.refresh_native_themes(cx);
                }
                if data["revealed"] != true {
                    self.theme_notice("reveal", cx);
                }
                cx.notify();
                return;
            }
            RequestKind::PackageChange if data["manifest"].is_object() => {
                state.manager.clear_css();
                self.live_settings.system.extensions.invalidate()
            }
            RequestKind::Reset if data["manifest"].is_object() => state.manager.clear_css(),
            _ => {}
        }
        if let Some(issue) = data.get("issue").and_then(Value::as_str) {
            if !data["manifest"].is_object() {
                self.theme_error(issue, cx);
                return;
            }
            // A failed preference save can accompany a successful package
            // install. Keep the request alive until all its assets arrive.
            self.theme_notice(issue, cx);
        }
        if !preview && data["replace"].is_object() {
            let state = &mut self.settings.appearance.themes;
            state.pending = None;
            if std::mem::take(&mut state.reload) {
                self.refresh_native_themes(cx);
                return;
            }
            match serde_json::from_value(data["replace"].take()) {
                Ok(item) => state.manager.replace(item),
                Err(_) => self.theme_error("request_failed", cx),
            }
            cx.notify();
            return;
        }
        // A preview has its own envelope and cannot redirect an active
        // installation. Validate its identity before allocating resources.
        let key = if preview { "preview" } else { "manifest" };
        let package = if data[key].is_object() {
            Package::start(data[key].take())
        } else {
            self.settings.appearance.themes.staging.take()
        };
        let package =
            package.filter(|p| !preview || self.settings.appearance.themes.accepts_preview(p));
        let Some(mut package) = package else {
            self.theme_error("request_failed", cx);
            return;
        };
        if request == RequestKind::Darken && data.get("issue").is_none() {
            self.notice(
                self.theme
                    .setting("marketplace:themes.tweaks.darkenApplied"),
                cx,
            );
        }
        if data.get("resources").is_some() {
            let Ok(page) = serde_json::from_value::<ResourcePage>(data) else {
                self.theme_error("request_failed", cx);
                return;
            };
            let previous = self.settings.appearance.themes.active.art.reusable();
            let task = cx.background_executor().spawn(async move {
                package.append(page)?;
                if package.bytes.len() == package.manifest.asset_count {
                    package.decode_fonts();
                    package.decode_artwork(&previous);
                }
                Some(package)
            });
            cx.spawn_in(window, async move |view, cx| {
                let loaded = task.await;
                let _ = cx.update(|window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if !this.pending_theme_response(token) {
                            return;
                        }
                        match loaded {
                            Some(next) => this.advance_theme(next, preview, window, cx),
                            None => this.theme_error("request_failed", cx),
                        }
                    });
                });
            })
            .detach();
        } else {
            self.advance_theme(package, preview, window, cx)
        }
    }

    fn advance_theme(
        &mut self,
        mut package: Package,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefs = self.theme_prefs();
        let state = &mut self.settings.appearance.themes;
        state.pending = None;
        if std::mem::take(&mut state.reload)
            || state.changed_during_request(
                &prefs,
                if preview {
                    &state.active.manifest
                } else {
                    &package.manifest
                },
            )
        {
            self.refresh_native_themes(cx);
            return;
        }
        if package.bytes.len() < package.manifest.asset_count {
            let data = if preview {
                json!({"action":"themePreviewAssets","id":package.manifest.chosen,"offset":package.bytes.len()})
            } else {
                json!({"action":"themeAssets","generation":package.manifest.generation,"offset":package.bytes.len()})
            };
            state.staging = Some(package);
            self.send_theme_action(data, cx);
            return;
        }
        if preview {
            if self.page == Page::Marketplace && state.accepts_preview(&package) {
                state.manager.install_preview(package, cx);
            }
            self.commit_theme_css(false, cx);
            cx.notify();
            return;
        }
        if state.recovery.reason.is_some()
            && !state.recovery.leaving
            && package.manifest.safe_mode.is_none()
        {
            self.theme_error("request_failed", cx);
            return;
        }
        package.register_fonts(cx);
        paint::install(&package);
        // Once the decoded art and fonts have been installed, the only raw
        // resource bytes still consumed by the client are its audio cues.
        package.bytes.retain(|id, _| {
            package
                .mime
                .get(id)
                .is_some_and(|mime| mime.starts_with("audio/"))
        });
        let state = &mut self.settings.appearance.themes;
        state.seen = Some(prefs);
        state.recovery.reason = package.manifest.safe_mode;
        state.recovery.leaving = false;
        if state.dialog.take().is_some() {
            self.notice(
                self.theme.tr(
                    "The installed themes changed. Reopen the export dialog.",
                    "已安装的主题已变化，请重新打开导出窗口。",
                ),
                cx,
            );
        }
        let state = &mut self.settings.appearance.themes;
        state.manager.reconcile(&package.manifest);
        state.active = package;
        self.apply_color_mode(window, cx);
        self.apply_window_appearance(window, cx);
        self.reload_theme_preview(cx);
        cx.notify()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_motion_is_per_variant_and_cannot_override_accessibility_preferences() {
        let mut settings = Settings::default();
        settings.set_system_motion(false);
        settings.last_theme_dark = Some(true);
        settings
            .appearance
            .themes
            .active
            .manifest
            .dark
            .reduce_motion = true;
        assert!(settings.reduce_motion());
        settings.last_theme_dark = Some(false);
        assert!(!settings.reduce_motion());
        settings.always_reduce_motion = true;
        assert!(settings.reduce_motion());
        settings.always_reduce_motion = false;
        settings.set_system_motion(true);
        assert!(settings.reduce_motion());
        settings.set_system_motion(false);
        settings.last_theme_dark = Some(true);
        settings.appearance.themes.active = Package::default();
        assert!(!settings.reduce_motion());
    }
}
