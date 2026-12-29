use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, SharedString, div, img, prelude::*, px,
};

use crate::{
    Workbench,
    settings::controls::{card, secondary_btn},
    ui::{Theme, col, row},
};

pub(super) const KETTU_APP_VERSION: &str = env!("KETTU_APP_VERSION");
pub(super) const CONTACT_EMAIL: &str = "hello@kettu.sh";
pub(super) const SOURCE_URL: &str = "https://github.com/Ariember/Kettu";
const DOCS_URL: &str = "https://github.com/Ariember/Kettu#readme";
pub(super) const GITHUB_CLI_URL: &str = "https://cli.github.com";
pub(super) const RELEASES_URL: &str = "https://github.com/Ariember/Kettu/releases";
pub(super) const BUG_ISSUE_URL: &str =
    "https://github.com/Ariember/Kettu/issues/new?template=bug.yml";
pub(super) const FEATURE_ISSUE_URL: &str =
    "https://github.com/Ariember/Kettu/issues/new?template=feature.yml";
pub(super) const X_URL: &str = "https://x.com/KettuAI";
pub(super) const WECHAT_URL: &str = "https://www.kettu.sh/community/";
pub(super) const WECHAT_URL_ZH: &str = "https://www.kettu.sh/zh-CN/community/";
// Keep these four public web destinations aligned with src/shared/browser.ts.
const EXTENSION_DOCS: &str = "https://www.kettu.sh/docs/workbench/browser-extension/";
const EXTENSION_DOCS_ZH: &str = "https://www.kettu.sh/zh-CN/docs/workbench/browser-extension/";
const EXTENSION_DOWNLOAD: &str = "https://www.kettu.sh/download/#extension";
const EXTENSION_DOWNLOAD_ZH: &str = "https://www.kettu.sh/zh-CN/download/#extension";

pub(super) fn browser_extension_links(zh: bool) -> (&'static str, &'static str) {
    if zh {
        (EXTENSION_DOCS_ZH, EXTENSION_DOWNLOAD_ZH)
    } else {
        (EXTENSION_DOCS, EXTENSION_DOWNLOAD)
    }
}

const ALLOWED_PUBLIC_URLS: &[&str] = &[
    SOURCE_URL,
    DOCS_URL,
    GITHUB_CLI_URL,
    RELEASES_URL,
    BUG_ISSUE_URL,
    FEATURE_ISSUE_URL,
    X_URL,
    WECHAT_URL,
    WECHAT_URL_ZH,
    EXTENSION_DOCS,
    EXTENSION_DOCS_ZH,
    EXTENSION_DOWNLOAD,
    EXTENSION_DOWNLOAD_ZH,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServiceStatus {
    Connected,
    Connecting,
    Disconnected,
    Error,
}

impl ServiceStatus {
    pub(super) fn current(this: &Workbench) -> Self {
        if this
            .live
            .as_ref()
            .is_some_and(|state| state.error.is_some())
        {
            Self::Error
        } else if this.host.as_ref().is_none_or(|host| host.disconnected()) {
            Self::Disconnected
        } else if this.live_settings.failed {
            Self::Error
        } else if this.services_ready() && this.live_settings.loaded() {
            Self::Connected
        } else {
            Self::Connecting
        }
    }

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Connected => t.tr("Connected", "已连接"),
            Self::Connecting => t.tr("Connecting", "连接中"),
            Self::Disconnected => t.tr("Disconnected", "已断开"),
            Self::Error => t.tr("Error", "连接异常"),
        }
    }

    pub(super) fn can_retry(self) -> bool {
        matches!(self, Self::Disconnected | Self::Error)
    }
}

// Keep clipboard diagnostics restricted to public runtime fields:
// never include host payloads, paths, credentials, user strings, or logs.
pub(super) fn diagnostics(zh: bool, dark: bool, status: ServiceStatus) -> String {
    let language = if zh { "zh-CN" } else { "en" };
    let theme = if dark { "dark" } else { "light" };
    let service = match status {
        ServiceStatus::Connected => "connected",
        ServiceStatus::Connecting => "connecting",
        ServiceStatus::Disconnected => "disconnected",
        ServiceStatus::Error => "error",
    };
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    format!(
        "Kettu {KETTU_APP_VERSION}\nPlatform: {os}/{arch}\nRuntime: Rust + GPUI\nLanguage: {language}\nTheme: {theme}\nLocal service: {service}"
    )
}

pub(super) fn community_url(zh: bool) -> &'static str {
    if zh { WECHAT_URL_ZH } else { WECHAT_URL }
}

pub(super) fn is_allowed_public_url(url: &str) -> bool {
    ALLOWED_PUBLIC_URLS.contains(&url)
}

impl Workbench {
    pub(crate) fn open_sidebar_docs(&mut self, cx: &mut Context<Self>) {
        open_public_url(self, DOCS_URL, cx);
    }
}

pub(super) fn open_public_url(
    this: &mut Workbench,
    url: &'static str,
    cx: &mut Context<Workbench>,
) {
    if !is_allowed_public_url(url) {
        return;
    }
    #[cfg(feature = "visual-tests")]
    if let Some(requests) = &mut this.links.intercepted {
        requests.push(url.to_owned());
        return;
    }
    let _ = this;
    cx.open_url(url);
}

pub(super) fn copy_diagnostics_btn(
    t: Theme,
    id: &'static str,
    label: &str,
    notice_en: &'static str,
    notice_zh: &'static str,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    secondary_btn(t, id, label, Some("Copy01Icon"), cx, move |this, _, cx| {
        let summary = diagnostics(this.theme.zh, this.theme.dark, ServiceStatus::current(this));
        cx.write_to_clipboard(ClipboardItem::new_string(summary));
        this.notice(this.theme.tr(notice_en, notice_zh), cx);
    })
}

pub(super) fn retry_service_btn(
    t: Theme,
    id: &'static str,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    secondary_btn(
        t,
        id,
        t.tr("Retry", "重试"),
        Some("RefreshIcon"),
        cx,
        |this, window, cx| {
            if this.services_ready() {
                this.load_live_settings(cx);
            } else {
                this.retry_live(this.active, window, cx);
            }
        },
    )
}

pub(super) fn app_hero_card(this: &Workbench, subtitle: String, actions: Vec<AnyElement>) -> Div {
    let t = this.theme;
    let identity = row()
        .flex_1()
        .min_w_0()
        .gap(px(14.))
        .child(
            img(this.settings.app_icon_style.image())
                .size(px(48.))
                .flex_shrink_0(),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child("Kettu"),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(16.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("about.version.description")),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(16.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(subtitle)),
                ),
        );

    let action_bar = this.settings.row_state().apply(
        row()
            .id("about-github")
            .flex_wrap()
            .gap(px(8.))
            .children(actions),
        "about-github",
        t,
        true,
        t.setting("about.github.name"),
    );
    let inner = if this.settings.body_width < 360. * (t.ui / 13.).max(1.) {
        col()
            .p(px(16.))
            .gap(px(12.))
            .child(identity)
            .child(action_bar)
    } else {
        row()
            .p(px(16.))
            .gap(px(14.))
            .justify_between()
            .child(identity)
            .child(div().flex_shrink_0().child(action_bar))
    };

    card(t, true).child(inner)
}

pub(super) fn count_available_updates(flags: impl IntoIterator<Item = bool>) -> usize {
    flags.into_iter().filter(|&available| available).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_only_emits_public_runtime_fields() {
        let os = std::env::consts::OS;
        let arch = std::env::consts::ARCH;
        for (status, code) in [
            (ServiceStatus::Connected, "connected"),
            (ServiceStatus::Connecting, "connecting"),
            (ServiceStatus::Disconnected, "disconnected"),
            (ServiceStatus::Error, "error"),
        ] {
            assert_eq!(
                diagnostics(true, true, status),
                format!(
                    "Kettu {KETTU_APP_VERSION}\nPlatform: {os}/{arch}\nRuntime: Rust + GPUI\nLanguage: zh-CN\nTheme: dark\nLocal service: {code}"
                )
            );
            assert!(diagnostics(false, false, status).contains("\nLanguage: en\nTheme: light\n"));
        }
    }

    #[test]
    fn public_url_allowlist_only_accepts_fixed_https_urls() {
        for url in [
            SOURCE_URL,
            DOCS_URL,
            GITHUB_CLI_URL,
            RELEASES_URL,
            BUG_ISSUE_URL,
            FEATURE_ISSUE_URL,
            X_URL,
            WECHAT_URL,
            WECHAT_URL_ZH,
        ] {
            assert!(url.starts_with("https://"));
            assert!(is_allowed_public_url(url));
        }
        for (zh, prefix) in [
            (true, "https://www.kettu.sh/zh-CN/"),
            (false, "https://www.kettu.sh/"),
        ] {
            let (guide, download) = browser_extension_links(zh);
            assert_eq!(guide, format!("{prefix}docs/workbench/browser-extension/"));
            assert_eq!(download, format!("{prefix}download/#extension"));
            for url in [guide, download] {
                assert!(is_allowed_public_url(url));
                assert!(!is_allowed_public_url(&format!("{url}?redirect=elsewhere")));
            }
        }
        assert_eq!(community_url(true), WECHAT_URL_ZH);
        assert_eq!(community_url(false), WECHAT_URL);
        for rejected in [
            "http://github.com/Ariember/Kettu",
            "https://github.com/Ariember/Kettu?token=secret",
            "https://example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(!is_allowed_public_url(rejected));
        }
    }

    #[test]
    fn service_status_retryable_only_when_disconnected_or_error() {
        assert!(!ServiceStatus::Connected.can_retry());
        assert!(!ServiceStatus::Connecting.can_retry());
        assert!(ServiceStatus::Disconnected.can_retry());
        assert!(ServiceStatus::Error.can_retry());
    }

    #[test]
    fn available_updates_counts_only_true_entries() {
        assert_eq!(count_available_updates([]), 0);
        assert_eq!(count_available_updates([false, false]), 0);
        assert_eq!(count_available_updates([true, false, true]), 2);
    }
}
