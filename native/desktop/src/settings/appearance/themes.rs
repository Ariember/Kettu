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
    agent_icon, always_protected, color, custom, file_icon, heading, protected, radius,
    secure_dialog, ui_icon,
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
    Inspect,
    Bundle(package::Op),
    Export,
    Reveal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewTarget {
    Active,
    Local,
}

impl RequestKind {
    fn for_action(action: &Value) -> Self {
        match action.as_str() {
            Some("themeCssOpen") => Self::CssOpen,
            Some("themeCssSave") => Self::CssSave,
            Some("themeReset") => Self::Reset,
            Some("themePreview" | "themePreviewAssets") => Self::Preview,
            Some("themeInspectGithub" | "themeInspectLocal") => Self::Inspect,
            Some("themePackagePrepare") => Self::Bundle(package::Op::Prepare),
            Some("themePackagePage") => Self::Bundle(package::Op::Page),
            Some("themePackageRelease") => Self::Bundle(package::Op::Release),
            Some("themeExport") => Self::Export,
            Some("themeReveal") => Self::Reveal,
            Some("themeInstall" | "themeRemove" | "themeReplace") => Self::PackageChange,
            _ => Self::Read,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PackageMutation {
    #[default]
    None,
    Install,
    Update,
    Replace,
}

#[derive(Default)]
pub(super) struct NativeThemes {
    active: Package,
    #[cfg(feature = "visual-tests")]
    visual_scroll: Option<gpui::ScrollHandle>,
    pending: Option<u32>,
    request: RequestKind,
    mutation: PackageMutation,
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

#[derive(Clone, Debug)]
pub(crate) struct InstalledThemeSummary {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) author: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) active: bool,
    pub(crate) tweaked: bool,
    pub(crate) is_builtin: bool,
    pub(crate) light_bg: Option<u32>,
    pub(crate) light_accent: Option<u32>,
    pub(crate) dark_bg: Option<u32>,
    pub(crate) dark_accent: Option<u32>,
}

impl Settings {
    pub(crate) fn installed_theme_summaries(&self) -> Vec<InstalledThemeSummary> {
        let state = &self.appearance.themes;
        let manifest = &state.active.manifest;
        let chosen = if manifest.fallback {
            ""
        } else {
            manifest.chosen.as_str()
        };
        if manifest.installed.is_empty() {
            return vec![InstalledThemeSummary {
                id: "kettu".to_owned(),
                name: "Kettu".to_owned(),
                author: Some("Kettu".to_owned()),
                description: None,
                version: None,
                active: chosen.is_empty() || chosen == "kettu",
                tweaked: false,
                is_builtin: true,
                light_bg: None,
                light_accent: None,
                dark_bg: None,
                dark_accent: None,
            }];
        }
        manifest
            .installed
            .iter()
            .map(|entry| InstalledThemeSummary {
                id: entry.id.clone(),
                name: entry.name.clone(),
                author: entry.author.clone(),
                description: entry.description.clone(),
                version: entry.version.clone(),
                active: entry.id == chosen,
                tweaked: entry.tweaked,
                is_builtin: entry.id == "kettu",
                light_bg: entry.light.get("bg-app").copied(),
                light_accent: entry
                    .light
                    .get("control-on")
                    .or_else(|| entry.light.get("primary-from"))
                    .copied(),
                dark_bg: entry.dark.get("bg-app").copied(),
                dark_accent: entry
                    .dark
                    .get("control-on")
                    .or_else(|| entry.dark.get("primary-from"))
                    .copied(),
            })
            .collect()
    }

    pub(crate) fn installed_user_theme_count(&self) -> usize {
        self.appearance
            .themes
            .active
            .manifest
            .installed
            .iter()
            .filter(|entry| entry.id != "kettu")
            .count()
    }

    #[cfg(windows)]
    pub(crate) fn theme_app(&self, dark: bool) -> Option<Arc<image::RgbaImage>> {
        self.appearance.themes.active.art.apps[usize::from(dark)].clone()
    }

    pub(crate) fn theme_tray(&self, dark: bool) -> Option<Arc<image::RgbaImage>> {
        self.appearance.themes.active.art.trays[usize::from(dark)].clone()
    }

    pub(crate) fn theme_sound(&self, scenario: Scenario) -> Option<Arc<[u8]>> {
        self.appearance.themes.active.sound(scenario)
    }

    #[cfg(test)]
    pub(crate) fn set_test_theme_prose_font(&mut self, font: &str) {
        self.appearance.themes.active.manifest.fonts.prose = Some(font.to_owned());
    }

    #[cfg(test)]
    pub(crate) fn set_test_theme_heading_font(&mut self, font: &str) {
        self.appearance.themes.active.manifest.fonts.heading = Some(font.to_owned());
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
        paint::mode(dark);
        paint::trust_look(self.trust_in_kettu_look);
    }
}

fn theme_error_text(t: Theme, code: &str) -> &'static str {
    match code {
        "not-json" => t.tr(
            "The theme file is not valid JSON.",
            "主题文件不是有效的 JSON。",
        ),
        "not-theme" => t.tr(
            "This file is not a valid Kettu theme.",
            "此文件不是有效的 Kettu 主题。",
        ),
        "not-package" => t.tr(
            "This folder or archive does not contain a valid Kettu theme package.",
            "该文件夹或压缩包不包含有效的 Kettu 主题包。",
        ),
        "newer-format" => t.tr(
            "This theme uses a newer format not supported by this version of Kettu.",
            "此主题使用了更新的格式版本，当前 Kettu 不支持。",
        ),
        "newer-kettu" => t.tr(
            "This theme requires a newer version of Kettu.",
            "此主题需要更新版本的 Kettu。",
        ),
        "reserved-name" => t.tr(
            "The theme name \"Kettu\" is reserved and cannot be used.",
            "主题名称“Kettu”为保留名称，不能使用。",
        ),
        "missing-variant" => t.tr(
            "This theme is missing a required light or dark mode definition.",
            "此主题缺少必需的浅色或深色模式定义。",
        ),
        "invalid-field" => t.tr(
            "This theme contains an invalid manifest field.",
            "此主题包含无效的配置字段。",
        ),
        "invalid-color" => t.tr(
            "This theme contains an invalid color value.",
            "此主题包含无效的颜色值。",
        ),
        "too-large" | "file-too-large" => t.tr(
            "This theme package or one of its files exceeds the size limit.",
            "此主题包或其中单个文件超出了大小限制。",
        ),
        "unsafe-path" => t.tr(
            "This theme contains an unsafe path or symlink and was rejected.",
            "此主题包含不安全路径或符号链接，已被拒绝。",
        ),
        "disallowed-file" => t.tr(
            "This theme package contains a disallowed file type.",
            "此主题包包含不允许的文件类型。",
        ),
        "invalid-asset" => t.tr(
            "One of the theme's image or audio assets is invalid.",
            "主题中的图片或音频资源无效。",
        ),
        "invalid-font" => t.tr(
            "One of the theme's font files is invalid or unsupported.",
            "主题中的字体文件无效或不受支持。",
        ),
        "unsafe-svg" => t.tr(
            "An SVG asset in this theme contains disallowed scripts or external references.",
            "主题中的 SVG 资源包含不允许的脚本或外部引用。",
        ),
        "missing-asset" => t.tr(
            "This theme references a missing asset file.",
            "此主题引用了缺失的资源文件。",
        ),
        "css-import" => t.tr(
            "Theme CSS cannot use @import rules.",
            "主题 CSS 不允许使用 @import 规则。",
        ),
        "css-at-rule" => t.tr(
            "Theme CSS uses a disallowed at-rule.",
            "主题 CSS 使用了不允许的 @ 规则。",
        ),
        "css-url" => t.tr(
            "Theme CSS cannot reference external URLs.",
            "主题 CSS 不允许引用外部链接。",
        ),
        "css-syntax" | "css-content" | "invalid-css" => t.tr(
            "Theme stylesheet CSS is invalid or uses disallowed syntax.",
            "主题样式表 CSS 语法无效或包含受限内容。",
        ),
        "invalid_request" | "unreadable" => t.tr(
            "This theme could not be read or validated.",
            "无法读取或验证此主题。",
        ),
        "multiple-themes" => t.tr(
            "This repository contains multiple themes. Point to one theme folder.",
            "此仓库包含多个主题，请指定具体的主题子目录。",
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
        "rate-limited" => t.tr(
            "Too many requests. Try again in a moment.",
            "请求过于频繁，请稍后重试。",
        ),
        "network" | "unreachable" => t.tr(
            "Could not download the theme. Check your connection.",
            "无法下载主题，请检查网络连接。",
        ),
        "not-found" => t.tr("This theme is no longer available.", "此主题已不可用。"),
        "mismatch" => t.tr(
            "The theme package changed or failed verification. Reload and try again.",
            "主题包已变化或校验失败，请刷新后重试。",
        ),
        "conflict" | "not_found" => t.tr(
            "The installed theme changed. Reload the list and try again.",
            "已安装的主题发生了变化，请刷新列表后重试。",
        ),
        _ => t.tr("Could not load the selected theme.", "无法载入所选主题。"),
    }
}

pub(super) fn theme_error_detail(
    t: Theme,
    code: &str,
    required_version: Option<&str>,
    detail: Option<&str>,
) -> String {
    if code == "newer-kettu"
        && let Some(ver) = required_version.filter(|v| !v.is_empty())
    {
        return if t.zh {
            format!("此主题需要 Kettu {ver} 或更高版本。")
        } else {
            format!("This theme requires Kettu {ver} or newer.")
        };
    }
    if let Some(info) = detail.filter(|v| !v.is_empty()) {
        return match code {
            "missing-asset" => {
                if t.zh {
                    format!("此主题引用了缺失的资源文件（{info}）。")
                } else {
                    format!("This theme references a missing asset ({info}).")
                }
            }
            "css-at-rule" => {
                if t.zh {
                    format!("主题 CSS 使用了不允许的规则（{info}）。")
                } else {
                    format!("Theme CSS uses a disallowed at-rule ({info}).")
                }
            }
            "invalid-field" => {
                if t.zh {
                    format!("主题字段无效（{info}）。")
                } else {
                    format!("Theme field is invalid ({info}).")
                }
            }
            "invalid-color" => {
                if t.zh {
                    format!("主题颜色值无效（{info}）。")
                } else {
                    format!("Theme color value is invalid ({info}).")
                }
            }
            "missing-variant" => {
                if t.zh {
                    format!("此主题缺少必需的配色模式定义（{info}）。")
                } else {
                    format!("This theme is missing a required color mode definition ({info}).")
                }
            }
            _ => theme_error_text(t, code).to_owned(),
        };
    }
    theme_error_text(t, code).to_owned()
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
        state.mutation = PackageMutation::None;
        state.staging = None;
        state.seen = None;
        state.recovery.leaving = false;
        state.reload = false;
        state.manager = manager::Manager::default();
        state.dialog = None;
    }

    pub(crate) fn choose_installed_theme(&mut self, id: String, cx: &mut Context<Self>) {
        self.send_theme_action(json!({"action":"themeChoose","id":id}), cx);
    }

    pub(crate) fn open_appearance_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.section = crate::settings::SectionId::Appearance;
        self.overlay = Some(crate::actions::Overlay::Settings);
        self.sync_native_theme(cx);
        self.focus.focus(window, cx);
        cx.notify();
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
        let mutation = match data["action"].as_str() {
            Some("themeInstall") if data["update"] == true => PackageMutation::Update,
            Some("themeInstall") => PackageMutation::Install,
            Some("themeReplace") => PackageMutation::Replace,
            Some("themeAssets") => self.settings.appearance.themes.mutation,
            _ => PackageMutation::None,
        };
        let token = self.send_service("settings", self.active, data, cx);
        let state = &mut self.settings.appearance.themes;
        state.pending = token;
        state.request = kind;
        state.mutation = mutation;
        if token.is_none() {
            state.mutation = PackageMutation::None;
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
        self.theme_error_detail(code, None, None, cx);
    }

    fn theme_error_detail(
        &mut self,
        code: &str,
        required_version: Option<&str>,
        detail: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let request = self.settings.appearance.themes.request;
        if request == RequestKind::CssSave {
            self.css_error(code, cx);
        }
        let state = &mut self.settings.appearance.themes;
        state.pending = None;
        state.request = RequestKind::default();
        state.mutation = PackageMutation::None;
        state.staging = None;
        state.recovery.leaving = false;
        if request == RequestKind::Inspect {
            let message = theme_error_detail(self.theme, code, required_version, detail);
            state.manager.fail_inspection(message);
            if std::mem::take(&mut state.reload) {
                self.refresh_native_themes(cx);
            }
            cx.notify();
            return;
        }
        if state.recovery.reason.is_some() {
            state.active.manifest.safe_mode = None;
        }
        if std::mem::take(&mut state.reload) {
            self.refresh_native_themes(cx);
        }
        self.theme_notice_detail(code, required_version, detail, cx);
    }

    fn theme_notice(&mut self, code: &str, cx: &mut Context<Self>) {
        self.theme_notice_detail(code, None, None, cx);
    }

    fn theme_notice_detail(
        &mut self,
        code: &str,
        required_version: Option<&str>,
        detail: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let message = theme_error_detail(self.theme, code, required_version, detail);
        self.settings.appearance.themes.error = Some(message.clone());
        self.notice(message, cx);
        cx.notify()
    }

    pub(crate) fn pending_theme_response(&self, token: u32) -> bool {
        self.settings.appearance.themes.pending == Some(token)
    }

    pub(crate) fn loading_native_theme(&self) -> bool {
        self.settings.appearance.themes.pending.is_some()
    }

    pub(crate) fn receive_native_theme(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let RequestKind::Bundle(op) = self.settings.appearance.themes.request {
            self.receive_theme_package(op, result, cx);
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
        let library_open = self.theme_library_open();
        let state = &mut self.settings.appearance.themes;
        let request = std::mem::take(&mut state.request);
        let target = match request {
            RequestKind::Preview => PreviewTarget::Local,
            _ => PreviewTarget::Active,
        };
        let preview = target != PreviewTarget::Active;
        match request {
            RequestKind::Inspect => {
                state.pending = None;
                let reload = std::mem::take(&mut state.reload);
                match serde_json::from_value::<wire::ThemeInspection>(data["inspection"].take()) {
                    Ok(inspection) => state.manager.set_inspection(inspection),
                    Err(_) => state
                        .manager
                        .fail_inspection(theme_error_text(self.theme, "request_failed").to_owned()),
                }
                if reload {
                    self.refresh_native_themes(cx);
                }
                cx.notify();
                return;
            }
            RequestKind::Export => {
                state.pending = None;
                if std::mem::take(&mut state.reload) {
                    self.refresh_native_themes(cx);
                } else if library_open && state.recovery.reason.is_none() {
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
            let required = data
                .get("requiredVersion")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let detail = data
                .get("detail")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if !data["manifest"].is_object() {
                if request == RequestKind::Inspect {
                    self.settings.appearance.themes.request = request;
                    self.theme_error_detail(issue, required.as_deref(), detail.as_deref(), cx);
                } else {
                    let state = &mut self.settings.appearance.themes;
                    state.pending = None;
                    state.request = RequestKind::default();
                    state.mutation = PackageMutation::None;
                    state.staging = None;
                    if std::mem::take(&mut state.reload) {
                        self.refresh_native_themes(cx);
                    }
                    self.theme_notice_detail(issue, required.as_deref(), detail.as_deref(), cx);
                }
                return;
            }
            // A failed preference save can accompany a successful package
            // install. Keep the request alive until all its assets arrive.
            self.theme_notice_detail(issue, required.as_deref(), detail.as_deref(), cx);
        }
        if !preview && data["replace"].is_object() {
            let state = &mut self.settings.appearance.themes;
            state.pending = None;
            state.mutation = PackageMutation::None;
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
        let key = match target {
            PreviewTarget::Local => "preview",
            PreviewTarget::Active => "manifest",
        };
        let package = if data[key].is_object() {
            Package::start(data[key].take())
        } else {
            self.settings.appearance.themes.staging.take()
        };
        let package = package.filter(|p| match target {
            PreviewTarget::Active => true,
            PreviewTarget::Local => self.settings.appearance.themes.accepts_preview(p),
        });
        let Some(mut package) = package else {
            self.settings.appearance.themes.request = request;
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
                self.settings.appearance.themes.request = request;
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
                            Some(next) => this.advance_theme(next, target, window, cx),
                            None => {
                                this.settings.appearance.themes.request = request;
                                this.theme_error("request_failed", cx);
                            }
                        }
                    });
                });
            })
            .detach();
        } else {
            self.advance_theme(package, target, window, cx)
        }
    }

    fn advance_theme(
        &mut self,
        mut package: Package,
        target: PreviewTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = target != PreviewTarget::Active;
        let prefs = self.theme_prefs();
        let library_open = self.theme_library_open();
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
            let data = match target {
                PreviewTarget::Local => {
                    json!({"action":"themePreviewAssets","id":package.manifest.chosen,"offset":package.bytes.len()})
                }
                PreviewTarget::Active => {
                    json!({"action":"themeAssets","generation":package.manifest.generation,"offset":package.bytes.len()})
                }
            };
            state.staging = Some(package);
            self.send_theme_action(data, cx);
            return;
        }
        if target == PreviewTarget::Local {
            if library_open && state.accepts_preview(&package) {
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
        let mutation = std::mem::take(&mut state.mutation);
        let prev_chosen = state.active.manifest.chosen.clone();
        state.manager.reconcile(&package.manifest);
        let next_chosen = package.manifest.chosen.clone();
        let active_name = package.manifest.name.clone();
        state.active = package;
        self.apply_color_mode(window, cx);
        self.apply_window_appearance(window, cx);
        self.reload_theme_preview(cx);
        if mutation != PackageMutation::None {
            let switched = next_chosen != prev_chosen && !active_name.trim().is_empty();
            let message = match mutation {
                PackageMutation::Install if switched => {
                    if self.theme.zh {
                        format!("已应用主题：{active_name}")
                    } else {
                        format!("Theme applied: {active_name}")
                    }
                }
                PackageMutation::Install => {
                    self.theme.tr("Theme installed.", "已安装主题。").to_owned()
                }
                PackageMutation::Update => {
                    if self.theme.zh {
                        "已更新主题。".to_owned()
                    } else {
                        "Theme updated.".to_owned()
                    }
                }
                PackageMutation::Replace if switched => {
                    if self.theme.zh {
                        format!("已替换并应用主题：{active_name}")
                    } else {
                        format!("Theme replaced and applied: {active_name}")
                    }
                }
                PackageMutation::Replace => {
                    self.theme.tr("Theme replaced.", "已替换主题。").to_owned()
                }
                PackageMutation::None => String::new(),
            };
            if !message.is_empty() {
                self.notice(message, cx);
            }
        }
        cx.notify()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_error_detail_formats_compatibility_and_asset_reasons() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert!(theme_error_detail(en, "newer-kettu", Some("0.9.0"), None).contains("0.9.0"));
        assert!(theme_error_detail(zh, "newer-kettu", Some("0.9.0"), None).contains("0.9.0"));
        assert!(
            theme_error_detail(en, "missing-asset", None, Some("assets/bg.png"))
                .contains("assets/bg.png")
        );
        assert!(
            theme_error_detail(zh, "css-at-rule", None, Some("@keyframes")).contains("@keyframes")
        );
        assert!(theme_error_detail(en, "css-import", None, None).contains("@import"));
        assert!(theme_error_detail(en, "unsafe-svg", None, None).contains("SVG"));
    }

    #[test]
    fn local_preview_and_inspection_have_separate_request_kinds() {
        assert!(RequestKind::for_action(&json!("themePreview")) == RequestKind::Preview);
        assert!(RequestKind::for_action(&json!("themeInspectGithub")) == RequestKind::Inspect);
        assert!(RequestKind::for_action(&json!("themeInspectLocal")) == RequestKind::Inspect);
    }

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
