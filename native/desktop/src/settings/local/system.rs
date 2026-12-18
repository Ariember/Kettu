use gpui::{ClipboardItem, Context, Div, prelude::*, px};

use crate::{
    Workbench,
    settings::{
        SectionId,
        controls::{
            PillTone, card, first_group_head, group_head, nav_row, page_header, secondary_btn,
            setting_row, status_pill,
        },
    },
    ui::{col, icon, row},
};

use super::controls::{
    CONTACT_EMAIL, KETTU_APP_VERSION, NEW_ISSUE_URL, RELEASES_URL, SOURCE_URL, ServiceStatus,
    X_URL, app_hero_card, community_url, copy_diagnostics_btn, count_available_updates,
    open_public_url, retry_service_btn, status_row,
};

pub(super) fn advanced(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let status = ServiceStatus::current(this);
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);

    let diag_actions = row()
        .flex_wrap()
        .gap(px(6.))
        .when(status.can_retry(), |el| {
            el.child(retry_service_btn(t, "btn-live-adv-retry", cx))
        })
        .child(copy_diagnostics_btn(
            t,
            "btn-live-adv-copy-diag",
            t.tr("Copy summary", "复制摘要"),
            "Copied diagnostic summary to clipboard.",
            "已将运行环境诊断摘要复制到剪贴板。",
            cx,
        ));

    col()
        .child(page_header(
            t,
            t.tr("Advanced", "高级"),
            t.tr("Network environment and offline diagnostics.", "网络环境与离线诊断。"),
        ))
        .child(first_group_head(
            t,
            t.tr("Network", "网络"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(status_row(
            this,
            "advanced-proxy",
            true,
            t.tr("Proxy", "代理"),
            t.tr(
                "Uses the system environment proxy. Custom proxy overrides are not editable from GPUI yet.",
                "当前沿用系统环境代理；GPUI 暂未接入自定义代理配置。",
            ),
            PillTone::Neutral,
            t.tr("Environment", "系统环境"),
        )))
        .child(group_head(
            t,
            t.tr("Diagnostics", "诊断"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "advanced-diagnostics",
                    state,
                    true,
                    t.tr("Diagnostic environment summary", "运行环境诊断摘要"),
                    Some(&format!(
                        "{} · {os}/{arch} · {}",
                        status.label(t),
                        t.tr(
                            "Public runtime fields only; no credentials or paths.",
                            "仅含公开运行字段，不含凭据或本机路径。"
                        )
                    )),
                    diag_actions,
                ))
                .child(status_row(
                    this,
                    "advanced-host-diagnostics",
                    false,
                    t.tr(
                        "Problem reports, logs & debug mode",
                        "问题报告、日志目录与调试模式",
                    ),
                    t.tr(
                        "Report zip packaging, log folder actions, reproduction recording, detailed records, and debug ports are not wired in GPUI yet.",
                        "问题打包、打开日志目录、复现录制、详细记录与调试端口暂未接入 GPUI。",
                    ),
                    PillTone::Neutral,
                    t.tr("Not wired", "暂未接入"),
                )),
        )
}

pub(super) fn updates(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let agent_updates = this.live_settings.agents_overview.as_ref().map(|overview| {
        count_available_updates(overview.agents.iter().map(|agent| agent.update_available))
    });
    let agent_meta = match agent_updates {
        Some(n) if n > 0 => {
            if t.zh {
                format!("{n} 项可更新")
            } else {
                format!("{n} available")
            }
        }
        _ => t.tr("Open Agents", "打开智能体").to_owned(),
    };

    col()
        .child(page_header(
            t,
            t.tr("Updates", "更新"),
            t.tr(
                "Current native desktop version and agent CLI update checks.",
                "当前原生桌面版本与智能体 CLI 更新检查入口。",
            ),
        ))
        .child(app_hero_card(
            t,
            this.settings.narrow_page,
            format!("Kettu {KETTU_APP_VERSION}"),
            Some((PillTone::Neutral, t.tr("Manual updates", "手动更新"))),
            format!("Rust + GPUI · {os}/{arch}"),
            vec![
                secondary_btn(
                    t,
                    "btn-live-open-releases",
                    t.tr("Releases", "查看发布页"),
                    Some("ArrowUpRight01Icon"),
                    cx,
                    |this, _, cx| open_public_url(this, RELEASES_URL, cx),
                )
                .into_any_element(),
            ],
        ))
        .child(group_head(
            t,
            t.tr("Application updates", "应用更新"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(status_row(
            this,
            "updates-channel",
            true,
            t.tr("Automatic updates & release channel", "自动更新与发布通道"),
            t.tr(
                "No built-in updater is wired for the native GPUI build yet. Release channel, mirror, and background download toggles are inactive here.",
                "原生 GPUI 构建暂未接入内置更新器，发布通道、镜像源与自动下载偏好尚未生效。",
            ),
            PillTone::Neutral,
            t.tr("Not wired", "暂未接入"),
        )))
        .child(group_head(
            t,
            t.tr("Agent CLIs", "智能体 CLI"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(nav_row(
            t,
            ("updates-jump-agents", true),
            Some(icon("AiBrain01Icon", 16., t.c("shell-muted")).into_any_element()),
            (
                t.tr("Check installed agent CLI updates", "检查已安装智能体 CLI 更新"),
                Some(t.tr(
                    "Open Agents settings to inspect detected versions and run a read-only check.",
                    "前往「智能体」设置查看已检测版本并执行只读更新检查。",
                )),
            ),
            Some(&agent_meta),
            cx,
            |this, _, cx| {
                this.settings.open_section(SectionId::Agents);
                cx.notify();
            },
        )))
}

pub(super) fn about(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let status = ServiceStatus::current(this);
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);

    let diag_actions = row()
        .flex_wrap()
        .gap(px(6.))
        .when(status.can_retry(), |el| {
            el.child(retry_service_btn(t, "btn-live-about-retry", cx))
        })
        .child(copy_diagnostics_btn(
            t,
            "btn-live-about-copy-diag",
            t.tr("Copy diagnostics", "复制诊断摘要"),
            "Copied version, platform, language, theme and service status.",
            "已复制版本、平台、语言、主题和服务状态。",
            cx,
        ));

    col()
        .child(page_header(
            t,
            t.tr("About", "关于"),
            t.tr(
                "Version details, offline diagnostics, open-source license, and public links.",
                "版本构建信息、离线诊断、开源许可证与公开链接。",
            ),
        ))
        .child(app_hero_card(
            t,
            this.settings.narrow_page,
            "Kettu".to_owned(),
            None,
            format!(
                "{} {KETTU_APP_VERSION} · Rust + GPUI",
                t.tr("Version", "版本")
            ),
            vec![
                secondary_btn(
                    t,
                    "btn-live-about-github",
                    "GitHub",
                    Some("ArrowUpRight01Icon"),
                    cx,
                    |this, _, cx| open_public_url(this, SOURCE_URL, cx),
                )
                .into_any_element(),
                secondary_btn(
                    t,
                    "btn-live-copy-version",
                    t.tr("Copy version", "复制版本"),
                    Some("Copy01Icon"),
                    cx,
                    |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(format!(
                            "Kettu {KETTU_APP_VERSION} (Rust + GPUI)"
                        )));
                        this.notice(
                            this.theme.tr(
                                "Copied version string to clipboard.",
                                "已复制版本号信息到剪贴板。",
                            ),
                            cx,
                        );
                    },
                )
                .into_any_element(),
            ],
        ))
        .child(group_head(
            t,
            t.tr("Status & updates", "状态与更新"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "about-diagnostics",
                    state,
                    true,
                    t.tr("Local service", "本机服务"),
                    Some(&format!("{} · {os}/{arch} · Rust + GPUI", status.label(t))),
                    diag_actions,
                ))
                .child(nav_row(
                    t,
                    ("about-jump-updates", false),
                    Some(icon("RefreshIcon", 16., t.c("shell-muted")).into_any_element()),
                    (
                        t.tr("Updates", "更新"),
                        Some(&format!(
                            "{} {KETTU_APP_VERSION}",
                            t.tr("Current version", "当前版本")
                        )),
                    ),
                    Some(t.tr("View updates", "查看更新")),
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Updates);
                        cx.notify();
                    },
                )),
        )
        .child(group_head(
            t,
            t.tr("Contact & links", "联系与链接"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "about-issues",
                    state,
                    true,
                    t.tr("Issues & suggestions", "问题和建议"),
                    Some(t.tr(
                        "Open an issue on GitHub in any language.",
                        "在 GitHub 上提 issue，用什么语言都可以。",
                    )),
                    secondary_btn(
                        t,
                        "btn-live-about-issue",
                        t.tr("New issue", "新建 issue"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, _, cx| open_public_url(this, NEW_ISSUE_URL, cx),
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-contact",
                    state,
                    false,
                    t.tr("Email", "邮箱"),
                    Some(CONTACT_EMAIL),
                    secondary_btn(
                        t,
                        "btn-live-copy-email",
                        t.tr("Copy email", "复制邮箱"),
                        Some("Copy01Icon"),
                        cx,
                        |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                CONTACT_EMAIL.to_owned(),
                            ));
                            this.notice(
                                this.theme.tr(
                                    "Copied hello@kettu.sh to clipboard.",
                                    "已将 hello@kettu.sh 复制到剪贴板。",
                                ),
                                cx,
                            );
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-x",
                    state,
                    false,
                    "X",
                    Some("@KettuAI"),
                    secondary_btn(
                        t,
                        "btn-live-about-x",
                        t.tr("Open X", "前往 X"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, _, cx| open_public_url(this, X_URL, cx),
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-wechat",
                    state,
                    false,
                    t.tr("Community & WeChat group", "社区与微信群"),
                    Some(t.tr(
                        "Open the Kettu community page for the latest WeChat group QR.",
                        "打开 Kettu 社区页面查看最新微信群二维码。",
                    )),
                    secondary_btn(
                        t,
                        "btn-live-about-wechat",
                        t.tr("Open page", "打开页面"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, _, cx| {
                            let url = community_url(this.theme.zh);
                            open_public_url(this, url, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-info",
                    state,
                    false,
                    t.tr("Open-source license", "开源许可证"),
                    Some(t.tr(
                        "Licensed under GNU AGPL-3.0 with the affectUI exception.",
                        "遵循 GNU AGPL-3.0 协议（含 affectUI 附加许可例外）。",
                    )),
                    status_pill(t, PillTone::Neutral, "AGPL-3.0"),
                )),
        )
}
