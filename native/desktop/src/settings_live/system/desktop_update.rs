//! Native GPUI desktop application update bridge.
//! All release checks, SHA-256 verification and installer launches stay on the local host;
//! GPUI only displays sanitized status and triggers reviewed commands by revision.
use crate::{
    Workbench,
    settings::controls::{primary_btn, secondary_btn, setting_row},
    ui::row,
};
use gpui::{Context, Div, Stateful, Window, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

const RELEASES_BASE: &str = "https://github.com/Ariember/Kettu/releases";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Status,
    Check,
    Download,
    Cancel,
    Install,
    Reveal,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    action: String,
    revision: u64,
    pub(crate) current: String,
    pub(crate) development: bool,
    pub(crate) channel: String,
    pub(crate) phase: String,
    pub(crate) mode: String,
    pub(crate) checked: bool,
    pub(crate) target: Option<String>,
    pub(crate) progress: Option<u8>,
    pub(crate) can_check: bool,
    pub(crate) can_download: bool,
    pub(crate) can_install: bool,
    pub(crate) can_cancel: bool,
    pub(crate) can_reveal: bool,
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

impl Snapshot {
    fn parse(data: &Value) -> Option<Self> {
        let snap: Self = serde_json::from_value(data.clone()).ok()?;
        (snap.action == "desktopUpdate"
            && snap.revision > 0
            && valid_version(&snap.current)
            && matches!(snap.channel.as_str(), "stable" | "beta")
            && matches!(
                snap.phase.as_str(),
                "idle" | "checking" | "available" | "downloading" | "ready" | "error"
            )
            && matches!(snap.mode.as_str(), "install" | "link")
            && snap.target.as_deref().is_none_or(valid_version)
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
        matches!(self.phase.as_str(), "available" | "ready")
    }

    pub(crate) fn needs_attention(&self) -> bool {
        self.phase == "error"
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
    failed: bool,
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
        if token.is_some() && command == Command::Status {
            state.dirty = false;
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
        match result.as_ref().ok().and_then(Snapshot::parse) {
            Some(snap) => {
                quit_for_installer = command == Command::Install && snap.should_quit;
                state.snapshot = Some(snap);
                state.failed = false;
            }
            None => {
                state.failed = true;
                if command == Command::Install {
                    self.notice(
                        self.theme.tr(
                            "Could not launch the update installer.",
                            "无法启动更新安装程序。",
                        ),
                        cx,
                    );
                }
            }
        }
        let needs_refresh = self.live_settings.system.desktop_update.dirty;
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
                Some(t.setting("about.updates.ready").replace("{{version}}", ver))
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

        let (title, detail): (String, Option<String>) = match snap.phase.as_str() {
            "checking" => (
                t.setting("about.updates.checking").to_owned(),
                Some(
                    t.tr(
                        "Checking Ariember/Kettu on GitHub…",
                        "正在检查 GitHub 仓库 Ariember/Kettu 的最新发行版…",
                    )
                    .to_owned(),
                ),
            ),
            "available" => {
                let ver = snap.target.as_deref().unwrap_or("");
                let title = t
                    .setting("about.updates.available")
                    .replace("{{version}}", ver);
                let detail = if snap.development {
                    t.tr(
                        "Development build · Open Ariember/Kettu releases to download the installer.",
                        "当前为开发版本 · 可前往 Ariember/Kettu 发布页下载安装包。",
                    )
                    .to_owned()
                } else if snap.mode == "install" {
                    t.tr(
                        "Verified against Ariember/Kettu sha256sums.txt before installing.",
                        "下载后将对照 Ariember/Kettu 的 sha256sums.txt 进行 SHA-256 校验。",
                    )
                    .to_owned()
                } else {
                    t.tr(
                        "Open Ariember/Kettu releases on GitHub to download this version.",
                        "请前往 Ariember/Kettu 的 GitHub 发布页下载该版本。",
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
                    format!("正在从 Ariember/Kettu 下载并校验安装包 · {pct}%")
                } else {
                    format!("Downloading and verifying installer from Ariember/Kettu · {pct}%")
                };
                (title, Some(detail))
            }
            "ready" => {
                let ver = snap.target.as_deref().unwrap_or("");
                let title = t.setting("about.updates.ready").replace("{{version}}", ver);
                let detail = if cfg!(target_os = "windows") {
                    t.tr(
                        "SHA-256 verified. Launching the setup wizard will close Kettu so files can be updated.",
                        "SHA-256 校验通过。启动安装程序时将关闭 Kettu 以完成覆盖更新。",
                    )
                    .to_owned()
                } else if cfg!(target_os = "macos") {
                    t.setting("about.updates.downloadDetail").to_owned()
                } else {
                    t.tr(
                        "SHA-256 verified. Reveal the .deb package to install it.",
                        "SHA-256 校验通过。可在文件夹中查看 .deb 安装包进行安装。",
                    )
                    .to_owned()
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
                    _ => t
                        .tr(
                            "Could not reach Ariember/Kettu on GitHub. Check your network or proxy settings.",
                            "无法连接到 GitHub 上的 Ariember/Kettu，请检查网络或代理设置。",
                        )
                        .to_owned(),
                };
                (title, Some(detail))
            }
            _ => {
                if snap.checked {
                    (
                        t.setting("about.updates.upToDate").to_owned(),
                        Some(if t.zh {
                            format!("当前版本 v{} · 来源 Ariember/Kettu", snap.current)
                        } else {
                            format!("Version v{} · Source: Ariember/Kettu", snap.current)
                        }),
                    )
                } else if snap.development {
                    (
                        t.setting("about.updates.offDevelopment").to_owned(),
                        Some(
                            t.tr(
                                "You can still check Ariember/Kettu releases manually.",
                                "你仍可手动检查 Ariember/Kettu 的最新发行版。",
                            )
                            .to_owned(),
                        ),
                    )
                } else {
                    (
                        t.setting("about.updates.notChecked").to_owned(),
                        Some(if t.zh {
                            format!("当前版本 v{} · 来源 Ariember/Kettu", snap.current)
                        } else {
                            format!("Version v{} · Source: Ariember/Kettu", snap.current)
                        }),
                    )
                }
            }
        };

        let mut actions = row().flex_wrap().gap(px(8.));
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
        actions = actions.child(whats_new);
        if state.pending.is_some() {
            actions = actions.opacity(0.75);
        }

        setting_row(
            t,
            "updates-overview",
            row_state,
            true,
            &title,
            detail.as_deref(),
            div().child(actions),
        )
    }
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
        assert!(!snap.needs_attention());
        assert_eq!(
            release_page_url(snap.target.as_deref()),
            "https://github.com/Ariember/Kettu/releases/tag/v0.1.1"
        );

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
            "https://github.com/Ariember/Kettu/releases"
        );
        assert_eq!(
            release_page_url(Some("../escape")),
            "https://github.com/Ariember/Kettu/releases"
        );
    }
}
